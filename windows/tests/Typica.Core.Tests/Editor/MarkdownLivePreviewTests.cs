using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests.Editor;

public sealed class MarkdownLivePreviewTests
{
    private static FfiResolvedTheme BuildTheme(bool cjkLatinAutoSpacing = true)
    {
        var baseTheme = TypicaWorkspaceBridge.ResolveTheme("light");
        return baseTheme with
        {
            Typography = baseTheme.Typography with
            {
                CjkLatinAutoSpacing = cjkLatinAutoSpacing
            }
        };
    }

    [Fact]
    public void IncrementalUtf16EditsAndActiveLineSyntaxRevealPreserveRawMarkdown()
    {
        var initial = "# 🚀 Heading\n\nBody **bold** and `code` with [[note-1|Alias]] and ~~old~~.\n";
        using var session = new MarkdownEditorDocumentSession(initial);
        var idx = initial.IndexOf("Heading", StringComparison.Ordinal);
        var update = session.ApplyUtf16Edit(idx, "Heading".Length, "中文标题");

        Assert.Equal("# 🚀 中文标题\n\nBody **bold** and `code` with [[note-1|Alias]] and ~~old~~.\n", update.Source);

        var theme = BuildTheme();
        var bodyOffset = update.Source.IndexOf("Body", StringComparison.Ordinal);
        var planLine2Active = MarkdownLivePreviewPlanner.Build(
            update.Source,
            session.Document,
            bodyOffset,
            bodyOffset,
            activePreeditUtf16Range: null,
            theme);

        Assert.False(planLine2Active.SuspendedForPreedit);
        Assert.False(planLine2Active.SkippedDueToSize);
        Assert.Contains(planLine2Active.Runs, r => r.Role == MarkdownDecorationRole.Heading && r.HeadingLevel == 1);
        Assert.Contains(planLine2Active.Runs, r => r.Role == MarkdownDecorationRole.Bold);
        Assert.Contains(planLine2Active.Runs, r => r.Role == MarkdownDecorationRole.InlineCode);
        Assert.Contains(planLine2Active.Runs, r => r.Role == MarkdownDecorationRole.WikiLink);
        Assert.Contains(planLine2Active.Runs, r => r.Role == MarkdownDecorationRole.Strikethrough);

        Assert.Contains(planLine2Active.Runs, r => r.Role == MarkdownDecorationRole.SyntaxMuted && r.Utf16Start == 0 && r.Utf16Length == 2);
        var boldSyntaxStart = update.Source.IndexOf("**bold**", StringComparison.Ordinal);
        Assert.Contains(planLine2Active.Runs, r => r.Role == MarkdownDecorationRole.SyntaxRevealed && r.Utf16Start == boldSyntaxStart);

        var planHeadingActive = MarkdownLivePreviewPlanner.Build(
            update.Source,
            session.Document,
            2,
            2,
            activePreeditUtf16Range: null,
            theme);
        Assert.Contains(planHeadingActive.Runs, r => r.Role == MarkdownDecorationRole.SyntaxRevealed && r.Utf16Start == 0 && r.Utf16Length == 2);
        Assert.Contains(planHeadingActive.Runs, r => r.Role == MarkdownDecorationRole.SyntaxMuted && r.Utf16Start == boldSyntaxStart);
    }

    [Fact]
    public void ActivePreeditSuspendsLivePreviewAndCjkLatinSpacingDoesNotMutateText()
    {
        var source = "使用WinUI3渲染中文和123混合文本";
        var themeWithSpacing = BuildTheme(cjkLatinAutoSpacing: true);
        using var session = new MarkdownEditorDocumentSession(source);

        var suspendedPlan = MarkdownLivePreviewPlanner.Build(
            source,
            session.Document,
            selectionStartUtf16: 2,
            selectionEndUtf16: 2,
            activePreeditUtf16Range: (2, 5),
            themeWithSpacing);
        Assert.True(suspendedPlan.SuspendedForPreedit);
        Assert.Empty(suspendedPlan.Runs);

        var activePlan = MarkdownLivePreviewPlanner.Build(
            source,
            session.Document,
            selectionStartUtf16: 0,
            selectionEndUtf16: 0,
            activePreeditUtf16Range: null,
            themeWithSpacing);
        var spacingRuns = activePlan.Runs.Where(r => r.Role == MarkdownDecorationRole.CjkLatinSpacing).ToList();
        Assert.Equal(4, spacingRuns.Count);
        Assert.Equal("使用WinUI3渲染中文和123混合文本", session.Text);

        var themeWithoutSpacing = BuildTheme(cjkLatinAutoSpacing: false);
        var disabledPlan = MarkdownLivePreviewPlanner.Build(
            source,
            session.Document,
            selectionStartUtf16: 0,
            selectionEndUtf16: 0,
            activePreeditUtf16Range: null,
            themeWithoutSpacing);
        Assert.DoesNotContain(disabledPlan.Runs, r => r.Role == MarkdownDecorationRole.CjkLatinSpacing);

        var huge = new string('a', MarkdownLivePreviewPlanner.MaxLivePreviewUtf16Length + 1);
        var hugePlan = MarkdownLivePreviewPlanner.Build(huge, document: null, 0, 0, null, themeWithSpacing);
        Assert.True(hugePlan.SkippedDueToSize);
        Assert.Empty(hugePlan.Runs);
    }

    [Fact]
    public void SelectionFreePreviewMutesFirstLineSyntaxMarkers()
    {
        var theme = BuildTheme(cjkLatinAutoSpacing: false);

        var headingSource = "# 🚀 Heading\n\nBody **bold**";
        using var headingSession = new MarkdownEditorDocumentSession(headingSource);
        var headingPlan = MarkdownLivePreviewPlanner.Build(
            headingSource,
            headingSession.Document,
            selectionStartUtf16: -1,
            selectionEndUtf16: -1,
            activePreeditUtf16Range: null,
            theme);

        Assert.False(headingPlan.SuspendedForPreedit);
        Assert.False(headingPlan.SkippedDueToSize);
        Assert.DoesNotContain(headingPlan.Runs, r => r.Role == MarkdownDecorationRole.SyntaxRevealed);
        Assert.Contains(headingPlan.Runs, r => r.Role == MarkdownDecorationRole.SyntaxMuted && r.Utf16Start == 0 && r.Utf16Length == 2);

        var boldSource = "**bold** on first line\n\nTail";
        using var boldSession = new MarkdownEditorDocumentSession(boldSource);
        var boldPlan = MarkdownLivePreviewPlanner.Build(
            boldSource,
            boldSession.Document,
            selectionStartUtf16: -1,
            selectionEndUtf16: -1,
            activePreeditUtf16Range: null,
            theme);

        Assert.DoesNotContain(boldPlan.Runs, r => r.Role == MarkdownDecorationRole.SyntaxRevealed);
        Assert.Contains(boldPlan.Runs, r => r.Role == MarkdownDecorationRole.SyntaxMuted && r.Utf16Start == 0 && r.Utf16Length == 2);
        Assert.Contains(boldPlan.Runs, r => r.Role == MarkdownDecorationRole.SyntaxMuted && r.Utf16Start == 6 && r.Utf16Length == 2);
    }
}

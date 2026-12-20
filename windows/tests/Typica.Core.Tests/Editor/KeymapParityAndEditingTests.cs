using System.Text.Json;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests.Editor;

public sealed class KeymapParityAndEditingTests
{
    private static string FindRepoFile(string relativePath)
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir is not null)
        {
            var candidate = Path.Combine(dir.FullName, relativePath);
            if (File.Exists(candidate))
            {
                return candidate;
            }
            dir = dir.Parent;
        }
        throw new FileNotFoundException($"Could not locate {relativePath} above {AppContext.BaseDirectory}");
    }

    [Fact]
    public void KeymapCommandsAndModesMatchSpecsKeymapSchemaJson()
    {
        var schemaPath = FindRepoFile(Path.Combine("specs", "keymap-schema.json"));
        using var doc = JsonDocument.Parse(File.ReadAllText(schemaPath));
        var defs = doc.RootElement.GetProperty("$defs");

        var schemaCommands = defs.GetProperty("commandId")
            .GetProperty("enum")
            .EnumerateArray()
            .Select(e => e.GetString()!)
            .ToHashSet(StringComparer.Ordinal);

        var bridgeCommands = TypicaWorkspaceBridge.ListKeymapCommands()
            .Select(c => c.Id)
            .ToHashSet(StringComparer.Ordinal);

        Assert.Equal(schemaCommands, bridgeCommands);

        var schemaKeymapModes = defs.GetProperty("keymapMode")
            .GetProperty("enum")
            .EnumerateArray()
            .Select(e => e.GetString()!)
            .OrderBy(x => x, StringComparer.Ordinal)
            .ToArray();
        var ffiKeymapModes = Enum.GetNames<FfiKeymapMode>()
            .Select(n => n.ToLowerInvariant())
            .OrderBy(x => x, StringComparer.Ordinal)
            .ToArray();
        Assert.Equal(schemaKeymapModes, ffiKeymapModes);

        var schemaVimModes = defs.GetProperty("vimMode")
            .GetProperty("enum")
            .EnumerateArray()
            .Select(e => e.GetString()!)
            .OrderBy(x => x, StringComparer.Ordinal)
            .ToArray();
        var ffiVimModes = Enum.GetNames<FfiVimMode>()
            .Select(n => n == nameof(FfiVimMode.VisualLine) ? "visual_line" : n.ToLowerInvariant())
            .OrderBy(x => x, StringComparer.Ordinal)
            .ToArray();
        Assert.Equal(schemaVimModes, ffiVimModes);
    }

    [Fact]
    public void DefaultVimAndEmacsModesExecuteFullMotionsOperatorsAndChords()
    {
        var workspaceCommands = new List<string>();
        var executor = new TypicaEditingCommandExecutor(cmd => workspaceCommands.Add(cmd));
        var buffer = new TestableTextBuffer("alpha (beta gamma)\nline two\nline three\nline four");
        using var controller = new TypicaKeymapController(FfiKeymapMode.Default, new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));

        executor.HandleKey(new KeyInputEvent("k", Ctrl: true), controller, buffer);
        executor.HandleKey(new KeyInputEvent("s", Ctrl: true), controller, buffer);
        Assert.Contains("nav.quick_open", workspaceCommands);
        Assert.Contains("item.save", workspaceCommands);

        controller.SetMode(FfiKeymapMode.Emacs);
        executor.HandleKey(new KeyInputEvent("space", Ctrl: true), controller, buffer);
        executor.HandleKey(new KeyInputEvent("e", Ctrl: true), controller, buffer);
        executor.HandleKey(new KeyInputEvent("w", Alt: true), controller, buffer);
        Assert.Equal("alpha (beta gamma)", buffer.Clipboard);

        executor.HandleKey(new KeyInputEvent("a", Ctrl: true), controller, buffer);
        executor.HandleKey(new KeyInputEvent("k", Ctrl: true), controller, buffer);
        Assert.StartsWith("\nline two", buffer.BufferText, StringComparison.Ordinal);
        executor.HandleKey(new KeyInputEvent("y", Ctrl: true), controller, buffer);
        Assert.StartsWith("alpha (beta gamma)\n", buffer.BufferText, StringComparison.Ordinal);

        var cx = executor.HandleKey(new KeyInputEvent("x", Ctrl: true), controller, buffer);
        Assert.True(cx.Consumed);
        Assert.NotNull(cx.PendingHint);
        executor.HandleKey(new KeyInputEvent("s", Ctrl: true), controller, buffer);
        Assert.Contains("emacs.save_buffer", workspaceCommands);

        var isearchForward = executor.HandleKey(new KeyInputEvent("s", Ctrl: true), controller, buffer);
        Assert.True(isearchForward.Consumed);
        Assert.Equal("emacs.isearch_forward", isearchForward.Invocations.FirstOrDefault()?.CommandId);
        Assert.Contains("emacs.isearch_forward", workspaceCommands);

        var isearchBackward = executor.HandleKey(new KeyInputEvent("r", Ctrl: true), controller, buffer);
        Assert.True(isearchBackward.Consumed);
        Assert.Equal("emacs.isearch_backward", isearchBackward.Invocations.FirstOrDefault()?.CommandId);
        Assert.Contains("emacs.isearch_backward", workspaceCommands);

        controller.SetMode(FfiKeymapMode.Vim);
        buffer.Reset("one two three\n(inside parens)\nline3\nline4");
        executor.HandleKey(new KeyInputEvent("w"), controller, buffer);
        var dw = executor.HandleKey(new KeyInputEvent("d"), controller, buffer);
        Assert.NotNull(dw.PendingHint);
        executor.HandleKey(new KeyInputEvent("w"), controller, buffer);
        Assert.Equal("one three\n(inside parens)\nline3\nline4", buffer.BufferText);

        executor.HandleKey(new KeyInputEvent("."), controller, buffer);
        Assert.Equal("one \n(inside parens)\nline3\nline4", buffer.BufferText);

        executor.HandleKey(new KeyInputEvent("j"), controller, buffer);
        executor.HandleKey(new KeyInputEvent("f"), controller, buffer);
        executor.HandleKey(new KeyInputEvent("p"), controller, buffer);
        executor.HandleKey(new KeyInputEvent("c"), controller, buffer);
        executor.HandleKey(new KeyInputEvent("i"), controller, buffer);
        executor.HandleKey(new KeyInputEvent("("), controller, buffer);
        Assert.Equal(FfiVimMode.Insert, controller.VimMode);
        Assert.Equal("one \n()\nline3\nline4", buffer.BufferText);
        executor.HandleKey(new KeyInputEvent("escape"), controller, buffer);
        Assert.Equal(FfiVimMode.Normal, controller.VimMode);

        executor.HandleKey(new KeyInputEvent("u"), controller, buffer);
        Assert.Contains("(inside parens)", buffer.BufferText);

        var overridesJson = """
        {
          "version": 1,
          "imeAutoSwitch": true,
          "presets": {
            "default": {
              "bindings": [
                { "keys": "Ctrl+Shift+Y", "command": "editor.toggle_preview" }
              ]
            }
          }
        }
        """;
        controller.SetMode(FfiKeymapMode.Default);
        controller.SetOverridesJson(overridesJson);
        executor.HandleKey(new KeyInputEvent("y", Ctrl: true, Shift: true), controller, buffer);
        Assert.Contains("editor.toggle_preview", workspaceCommands);

        var emacsToggle = executor.HandleKey(new KeyInputEvent("e", Ctrl: true, Shift: true), controller, buffer);
        Assert.False(emacsToggle.Consumed);
        controller.SetMode(FfiKeymapMode.Emacs);
        executor.Execute(
            new FfiCommandInvocation("emacs.toggle_preview", 1, null, null, null, null, null, null),
            buffer,
            FfiKeymapMode.Emacs);
        executor.Execute(
            new FfiCommandInvocation("editor.toggle_split", 1, null, null, null, null, null, null),
            buffer,
            FfiKeymapMode.Default);
        executor.Execute(
            new FfiCommandInvocation("item.revisions", 1, null, null, null, null, null, null),
            buffer,
            FfiKeymapMode.Default);
        executor.Execute(
            new FfiCommandInvocation("editor.find", 1, null, null, null, null, null, null),
            buffer,
            FfiKeymapMode.Default);
        executor.Execute(
            new FfiCommandInvocation("editor.find_next", 1, null, null, null, null, null, null),
            buffer,
            FfiKeymapMode.Default);
        executor.Execute(
            new FfiCommandInvocation("editor.find_prev", 1, null, null, null, null, null, null),
            buffer,
            FfiKeymapMode.Default);
        executor.Execute(
            new FfiCommandInvocation("editor.replace", 1, null, null, null, null, null, null),
            buffer,
            FfiKeymapMode.Default);
        Assert.Contains("emacs.toggle_preview", workspaceCommands);
        Assert.Contains("editor.toggle_split", workspaceCommands);
        Assert.Contains("item.revisions", workspaceCommands);
        Assert.Contains("editor.find", workspaceCommands);
        Assert.Contains("editor.find_next", workspaceCommands);
        Assert.Contains("editor.find_prev", workspaceCommands);
        Assert.Contains("editor.replace", workspaceCommands);
    }

    [Fact]
    public void EmacsYankPopOnlyReplacesImmediatelyAfterYankOrYankPop()
    {
        var executor = new TypicaEditingCommandExecutor();
        var buffer = new TestableTextBuffer("first\nsecond\n");
        using var controller = new TypicaKeymapController(FfiKeymapMode.Emacs, new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));

        executor.HandleKey(new KeyInputEvent("k", Ctrl: true), controller, buffer);
        executor.HandleKey(new KeyInputEvent("d", Ctrl: true), controller, buffer);
        executor.HandleKey(new KeyInputEvent("k", Ctrl: true), controller, buffer);
        executor.HandleKey(new KeyInputEvent("d", Ctrl: true), controller, buffer);
        Assert.Equal(string.Empty, buffer.BufferText);

        executor.HandleKey(new KeyInputEvent("y", Ctrl: true), controller, buffer);
        Assert.Equal("second", buffer.BufferText);

        executor.HandleKey(new KeyInputEvent("y", Alt: true), controller, buffer);
        Assert.Equal("first", buffer.BufferText);

        executor.HandleKey(new KeyInputEvent("b", Ctrl: true), controller, buffer);
        executor.HandleKey(new KeyInputEvent("y", Alt: true), controller, buffer);
        Assert.Equal("first", buffer.BufferText);

        buffer.Reset(string.Empty);
        executor.HandleKey(new KeyInputEvent("y", Ctrl: true), controller, buffer);
        Assert.Equal("first", buffer.BufferText);

        var passThrough = executor.HandleKey(new KeyInputEvent("a"), controller, buffer);
        Assert.False(passThrough.Consumed);
        executor.HandleKey(new KeyInputEvent("y", Alt: true), controller, buffer);
        Assert.Equal("first", buffer.BufferText);

        buffer.Reset(string.Empty);
        executor.HandleKey(new KeyInputEvent("y", Ctrl: true), controller, buffer);
        Assert.Equal("first", buffer.BufferText);

        buffer.ReplaceUtf16Range(new Utf16Range(buffer.BufferText.Length, 0), "!");
        executor.HandleKey(new KeyInputEvent("y", Alt: true), controller, buffer);
        Assert.Equal("first!", buffer.BufferText);
    }

    [Fact]
    public void RemoteKeymapOverridesRejectsUnapprovedSensitiveCommandsAndPreservesPriorOverrides()
    {
        const string safeOverrides =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+p\",\"command\":\"editor.insert_link\",\"args\":{\"text\":\"Prior\",\"url\":\"https://prior.example\"}}]}";
        const string sensitiveOverrides =
            "{\"version\":1,\"global\":[{\"keys\":\"Ctrl+Alt+d\",\"command\":\"item.delete\"},{\"keys\":\"Ctrl+Alt+l\",\"command\":\"app.lock_vault\"}]}";

        Assert.Empty(TypicaWorkspaceBridge.ListSensitiveRemoteKeymapCommands(safeOverrides));
        Assert.Equal(
            new[] { "item.delete", "app.lock_vault" },
            TypicaWorkspaceBridge.ListSensitiveRemoteKeymapCommands(sensitiveOverrides));

        TypicaWorkspaceBridge.ValidateRemoteKeymapOverridesJson(safeOverrides, locallyApproved: false);
        Assert.Throws<FfiException.InvalidInput>(() =>
            TypicaWorkspaceBridge.ValidateRemoteKeymapOverridesJson(sensitiveOverrides, locallyApproved: false));
        TypicaWorkspaceBridge.ValidateRemoteKeymapOverridesJson(sensitiveOverrides, locallyApproved: true);

        var workspaceCommands = new List<string>();
        var executor = new TypicaEditingCommandExecutor(cmd => workspaceCommands.Add(cmd));
        var buffer = new TestableTextBuffer(string.Empty);
        using var controller = new TypicaKeymapController(
            FfiKeymapMode.Default,
            new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));

        controller.SetRemoteOverridesJson(safeOverrides, locallyApproved: false);
        Assert.Equal(safeOverrides, controller.OverridesJson);
        Assert.False(controller.OverridesAreLocallyApproved);

        var priorResult = executor.HandleKey(new KeyInputEvent("p", Ctrl: true, Alt: true), controller, buffer);
        Assert.True(priorResult.Consumed);
        Assert.Equal("[Prior](https://prior.example)", buffer.BufferText);

        Assert.Throws<FfiException.InvalidInput>(() =>
            controller.SetRemoteOverridesJson(sensitiveOverrides, locallyApproved: false));
        Assert.Equal(safeOverrides, controller.OverridesJson);
        Assert.False(controller.OverridesAreLocallyApproved);

        buffer.Reset(string.Empty);
        var priorStillActive = executor.HandleKey(new KeyInputEvent("p", Ctrl: true, Alt: true), controller, buffer);
        Assert.True(priorStillActive.Consumed);
        Assert.Equal("[Prior](https://prior.example)", buffer.BufferText);

        var blockedDelete = executor.HandleKey(new KeyInputEvent("d", Ctrl: true, Alt: true), controller, buffer);
        Assert.DoesNotContain("item.delete", blockedDelete.Commands);
        Assert.DoesNotContain("item.delete", workspaceCommands);

        controller.SetRemoteOverridesJson(sensitiveOverrides, locallyApproved: true);
        Assert.Equal(sensitiveOverrides, controller.OverridesJson);
        Assert.True(controller.OverridesAreLocallyApproved);

        var approvedDelete = executor.HandleKey(new KeyInputEvent("d", Ctrl: true, Alt: true), controller, buffer);
        Assert.Contains("item.delete", approvedDelete.Commands);
        Assert.Contains("item.delete", workspaceCommands);
    }

    [Fact]
    public void VimSearchCountsAndEmacsFindFileForwardToWorkspaceCommands()
    {
        var workspaceCommands = new List<string>();
        var executor = new TypicaEditingCommandExecutor(cmd => workspaceCommands.Add(cmd));
        var buffer = new TestableTextBuffer("alpha mid alpha tail alpha");
        using var vimController = new TypicaKeymapController(
            FfiKeymapMode.Vim,
            new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));

        var forwardRes = executor.HandleKey(new KeyInputEvent("/"), vimController, buffer);
        Assert.Equal("vim.search_forward", forwardRes.Invocations.FirstOrDefault()?.CommandId);

        var backwardRes = executor.HandleKey(new KeyInputEvent("?"), vimController, buffer);
        Assert.Equal("vim.search_backward", backwardRes.Invocations.FirstOrDefault()?.CommandId);

        executor.HandleKey(new KeyInputEvent("3"), vimController, buffer);
        var nextCountRes = executor.HandleKey(new KeyInputEvent("n"), vimController, buffer);
        Assert.Equal("vim.search_next", nextCountRes.Invocations.FirstOrDefault()?.CommandId);
        Assert.Equal(3u, nextCountRes.Invocations.FirstOrDefault()?.Count);

        executor.HandleKey(new KeyInputEvent("2"), vimController, buffer);
        var prevCountRes = executor.HandleKey(new KeyInputEvent("N", Shift: true), vimController, buffer);
        Assert.Equal("vim.search_prev", prevCountRes.Invocations.FirstOrDefault()?.CommandId);
        Assert.Equal(2u, prevCountRes.Invocations.FirstOrDefault()?.Count);

        using var emacsController = new TypicaKeymapController(
            FfiKeymapMode.Emacs,
            new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));
        executor.HandleKey(new KeyInputEvent("x", Ctrl: true), emacsController, buffer);
        var findFileRes = executor.HandleKey(new KeyInputEvent("f", Ctrl: true), emacsController, buffer);
        Assert.Equal("emacs.find_file", findFileRes.Invocations.FirstOrDefault()?.CommandId);

        Assert.Equal(
            new[]
            {
                "vim.search_forward",
                "vim.search_backward",
                "vim.search_next",
                "vim.search_next",
                "vim.search_next",
                "vim.search_prev",
                "vim.search_prev",
                "emacs.find_file"
            },
            workspaceCommands);
    }

    private static FfiCommandInvocation DirectInvocation(
        string commandId,
        uint count = 1,
        string? register = null,
        string? argsJson = null) =>
        new(commandId, count, register, null, null, null, null, argsJson);

    [Fact]
    public void VimDirectMoveLineNumberOverridesAndFallbacks()
    {
        var executor = new TypicaEditingCommandExecutor();
        var buffer = new TestableTextBuffer("  first\n    second\nthird\n  fourth");

        executor.Execute(DirectInvocation("vim.move_line_number", argsJson: "{\"line\":2}"), buffer);
        Assert.Equal(new Utf16Range(12, 0), buffer.SelectedUtf16Range);

        executor.Execute(DirectInvocation("vim.move_line_number", count: 5, argsJson: "{\"line\":1}"), buffer);
        Assert.Equal(new Utf16Range(2, 0), buffer.SelectedUtf16Range);

        executor.Execute(DirectInvocation("vim.move_line_number", count: 3), buffer);
        Assert.Equal(new Utf16Range(19, 0), buffer.SelectedUtf16Range);

        executor.Execute(DirectInvocation("vim.move_line_number"), buffer);
        Assert.Equal(new Utf16Range(25, 0), buffer.SelectedUtf16Range);

        const string overrides =
            "{\"version\":1,\"presets\":{\"vim\":{\"normal\":[{\"keys\":\"Ctrl+g\",\"command\":\"vim.move_line_number\",\"args\":{\"line\":2}},{\"keys\":\"Ctrl+e\",\"command\":\"vim.move_line_number\"}]}}}";
        using var controller = new TypicaKeymapController(
            FfiKeymapMode.Vim,
            new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()),
            overrides);
        buffer.SelectedUtf16Range = new Utf16Range(0, 0);

        executor.HandleKey(new KeyInputEvent("g", Ctrl: true), controller, buffer);
        Assert.Equal(new Utf16Range(12, 0), buffer.SelectedUtf16Range);

        executor.HandleKey(new KeyInputEvent("e", Ctrl: true), controller, buffer);
        Assert.Equal(new Utf16Range(25, 0), buffer.SelectedUtf16Range);

        buffer.Reset("aa\nbb\ncc");
        executor.HandleKey(new KeyInputEvent("v"), controller, buffer);
        executor.Execute(
            DirectInvocation("vim.move_line_number", count: 2),
            buffer,
            FfiKeymapMode.Vim,
            FfiVimMode.Visual,
            FfiVimMode.Visual);
        Assert.Equal(new Utf16Range(0, 4), buffer.SelectedUtf16Range);
    }

    [Fact]
    public void VimDirectLineAndToLineEndOperatorOverridesAndDotRepeat()
    {
        var executor = new TypicaEditingCommandExecutor();
        var buffer = new TestableTextBuffer("one\ntwo\nthree\nfour");

        executor.Execute(DirectInvocation("vim.yank_line", count: 2, register: "a"), buffer);
        Assert.Equal("one\ntwo\nthree\nfour", buffer.BufferText);
        Assert.Equal("one\ntwo\n", buffer.Clipboard);

        executor.Execute(DirectInvocation("vim.delete_line"), buffer);
        Assert.Equal("two\nthree\nfour", buffer.BufferText);
        Assert.Equal("one\n", buffer.Clipboard);

        executor.Execute(DirectInvocation("vim.repeat_last"), buffer);
        Assert.Equal("three\nfour", buffer.BufferText);
        Assert.Equal("two\n", buffer.Clipboard);

        executor.Execute(DirectInvocation("vim.put_after", register: "a"), buffer);
        Assert.Equal("three\none\ntwo\nfour", buffer.BufferText);

        buffer.Reset("alpha beta\ngamma delta", new Utf16Range(6, 0));
        executor.Execute(DirectInvocation("vim.delete_to_line_end"), buffer);
        Assert.Equal("alpha \ngamma delta", buffer.BufferText);
        Assert.Equal("beta", buffer.Clipboard);

        buffer.SelectedUtf16Range = new Utf16Range(13, 0);
        executor.Execute(DirectInvocation("vim.repeat_last"), buffer);
        Assert.Equal("alpha \ngamma ", buffer.BufferText);

        const string overrides =
            "{\"version\":1,\"presets\":{\"vim\":{\"normal\":[{\"keys\":\"Ctrl+l\",\"command\":\"vim.change_line\"},{\"keys\":\"Ctrl+k\",\"command\":\"vim.change_to_line_end\"}]}}}";
        using var controller = new TypicaKeymapController(
            FfiKeymapMode.Vim,
            new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()),
            overrides);
        buffer.Reset("first\nsecond\nthird", new Utf16Range(1, 0));

        var changeLineOutcome = executor.HandleKey(new KeyInputEvent("l", Ctrl: true), controller, buffer);
        Assert.Equal(FfiVimMode.Insert, changeLineOutcome.VimMode);
        Assert.Equal("\nsecond\nthird", buffer.BufferText);
        Assert.Equal("first\n", buffer.Clipboard);
        buffer.ReplaceUtf16Range(buffer.SelectedUtf16Range, "replaced");
        executor.HandleKey(new KeyInputEvent("escape"), controller, buffer);
        Assert.Equal(FfiVimMode.Normal, controller.VimMode);
        Assert.Equal("replaced\nsecond\nthird", buffer.BufferText);

        executor.HandleKey(new KeyInputEvent("j"), controller, buffer);
        executor.HandleKey(new KeyInputEvent("."), controller, buffer);
        Assert.Equal("replaced\nreplaced\nthird", buffer.BufferText);

        buffer.Reset("head tail1\nlead tail2", new Utf16Range(5, 0));
        var changeEndOutcome = executor.HandleKey(new KeyInputEvent("k", Ctrl: true), controller, buffer);
        Assert.Equal(FfiVimMode.Insert, changeEndOutcome.VimMode);
        Assert.Equal("head \nlead tail2", buffer.BufferText);
        Assert.Equal("tail1", buffer.Clipboard);
        buffer.ReplaceUtf16Range(buffer.SelectedUtf16Range, "NEW");
        executor.HandleKey(new KeyInputEvent("escape"), controller, buffer);
        Assert.Equal(FfiVimMode.Normal, controller.VimMode);
        Assert.Equal("head NEW\nlead tail2", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(14, 0);
        executor.HandleKey(new KeyInputEvent("."), controller, buffer);
        Assert.Equal("head NEW\nlead NEW", buffer.BufferText);

        buffer.Reset("a\nb\nc", new Utf16Range(0, 0));
        executor.Execute(DirectInvocation("vim.indent_line", count: 2), buffer);
        Assert.Equal("  a\n  b\nc", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(8, 0);
        executor.Execute(DirectInvocation("vim.repeat_last"), buffer);
        Assert.Equal("  a\n  b\n  c", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(0, 0);
        executor.Execute(DirectInvocation("vim.outdent_line", count: 2), buffer);
        Assert.Equal("a\nb\n  c", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(4, 0);
        executor.Execute(DirectInvocation("vim.repeat_last"), buffer);
        Assert.Equal("a\nb\nc", buffer.BufferText);
    }

    [Fact]
    public void VimDirectMotionOperatorsVisualSelectionFallbackAndNoTargetNoOp()
    {
        var executor = new TypicaEditingCommandExecutor();
        var buffer = new TestableTextBuffer("  hello\n  world", new Utf16Range(2, 0));

        executor.Execute(DirectInvocation("vim.delete_line"), buffer);
        Assert.Equal("  world", buffer.BufferText);
        Assert.Equal("  hello\n", buffer.Clipboard);

        buffer.Reset("  hello\n  world", new Utf16Range(2, 0));
        foreach (var cmd in new[]
        {
            "vim.delete_motion",
            "vim.change_motion",
            "vim.yank_motion",
            "vim.indent_motion",
            "vim.outdent_motion"
        })
        {
            executor.Execute(DirectInvocation(cmd), buffer, FfiKeymapMode.Vim, FfiVimMode.Normal, FfiVimMode.Normal);
            Assert.Equal("  hello\n  world", buffer.BufferText);
            Assert.Equal(new Utf16Range(2, 0), buffer.SelectedUtf16Range);
            Assert.Equal("  hello\n", buffer.Clipboard);
        }

        buffer.SelectedUtf16Range = new Utf16Range(2, 5);
        executor.Execute(DirectInvocation("vim.delete_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.Normal, FfiVimMode.Normal);
        Assert.Equal("  hello\n  world", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(2, 0);
        executor.Execute(DirectInvocation("vim.delete_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.Visual, FfiVimMode.Normal);
        Assert.Equal("  hello\n  world", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(2, 5);
        executor.Execute(DirectInvocation("vim.yank_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.Visual, FfiVimMode.Normal);
        Assert.Equal("  hello\n  world", buffer.BufferText);
        Assert.Equal("hello", buffer.Clipboard);

        buffer.SelectedUtf16Range = new Utf16Range(2, 5);
        executor.Execute(DirectInvocation("vim.delete_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.Visual, FfiVimMode.Normal);
        Assert.Equal("  \n  world", buffer.BufferText);
        Assert.Equal("hello", buffer.Clipboard);

        buffer.Reset("alpha beta", new Utf16Range(6, 4));
        executor.Execute(DirectInvocation("vim.change_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.Visual, FfiVimMode.Insert);
        Assert.Equal("alpha ", buffer.BufferText);
        Assert.Equal("beta", buffer.Clipboard);
        buffer.ReplaceUtf16Range(buffer.SelectedUtf16Range, "gamma");
        executor.Execute(DirectInvocation("vim.enter_normal"), buffer, FfiKeymapMode.Vim, FfiVimMode.Insert, FfiVimMode.Normal);
        Assert.Equal("alpha gamma", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(0, 0);
        executor.Execute(DirectInvocation("vim.repeat_last"), buffer, FfiKeymapMode.Vim, FfiVimMode.Normal, FfiVimMode.Normal);
        Assert.Equal("alpha gamma", buffer.BufferText);

        buffer.Reset("one\ntwo\nthree", new Utf16Range(0, 6));
        executor.Execute(DirectInvocation("vim.indent_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.Visual, FfiVimMode.Normal);
        Assert.Equal("  one\n  two\nthree", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(0, 10);
        executor.Execute(DirectInvocation("vim.outdent_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.Visual, FfiVimMode.Normal);
        Assert.Equal("one\ntwo\nthree", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(0, 8);
        executor.Execute(DirectInvocation("vim.yank_motion", register: "b"), buffer, FfiKeymapMode.Vim, FfiVimMode.VisualLine, FfiVimMode.Normal);
        Assert.Equal("one\ntwo\n", buffer.Clipboard);

        buffer.SelectedUtf16Range = new Utf16Range(0, 4);
        executor.Execute(DirectInvocation("vim.delete_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.VisualLine, FfiVimMode.Normal);
        Assert.Equal("two\nthree", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(0, 0);
        executor.Execute(DirectInvocation("vim.delete_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.VisualLine, FfiVimMode.Normal);
        Assert.Equal("three", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(0, 0);
        executor.Execute(DirectInvocation("vim.indent_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.VisualLine, FfiVimMode.Normal);
        Assert.Equal("  three", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(0, 0);
        executor.Execute(DirectInvocation("vim.outdent_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.VisualLine, FfiVimMode.Normal);
        Assert.Equal("three", buffer.BufferText);

        buffer.SelectedUtf16Range = new Utf16Range(0, 5);
        executor.Execute(DirectInvocation("vim.change_motion"), buffer, FfiKeymapMode.Vim, FfiVimMode.VisualLine, FfiVimMode.Insert);
        Assert.Equal(string.Empty, buffer.BufferText);
    }
}

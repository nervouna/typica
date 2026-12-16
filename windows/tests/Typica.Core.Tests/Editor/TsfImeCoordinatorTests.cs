using Typica.Core.Editor;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests.Editor;

public sealed class TsfImeCoordinatorTests
{
    private static InMemoryTsfInputMethodSwitcher CreatePinyinSwitcher()
    {
        var profiles = new Dictionary<string, TsfInputMethodDescriptor>(StringComparer.Ordinal)
        {
            ["en-US"] = new("en-US", "English (US)", IsAscii: true, TsfImeBackend.Win32Tsf),
            ["zh-CN-pinyin"] = new("zh-CN-pinyin", "Microsoft Pinyin", IsAscii: false, TsfImeBackend.Win32Tsf)
        };
        return new InMemoryTsfInputMethodSwitcher("zh-CN-pinyin", "en-US", profiles);
    }

    [Fact]
    public void VimInsertPreeditGuardsEscapeAndCtrlBracketWithoutDroppingCjkComposition()
    {
        var switcher = CreatePinyinSwitcher();
        var ime = new TsfImeCoordinator(switcher);
        using var controller = new TypicaKeymapController(FfiKeymapMode.Vim, ime);

        var enterInsert = controller.HandleKey(new KeyInputEvent("i"));
        Assert.Equal(FfiVimMode.Insert, enterInsert.VimMode);

        controller.Ime.OnPreeditStart();
        controller.Ime.OnPreeditChanged("nihao", 0, 5);
        Assert.True(controller.Ime.HasActivePreedit);

        var typingDuringPreedit = controller.HandleKey(new KeyInputEvent("a"));
        Assert.True(typingDuringPreedit.ForwardToIme);
        Assert.False(typingDuringPreedit.Consumed);
        Assert.Empty(typingDuringPreedit.Commands);
        Assert.Equal(FfiVimMode.Insert, controller.VimMode);

        var escDuringPreedit = controller.HandleKey(new KeyInputEvent("escape"));
        Assert.True(escDuringPreedit.Consumed);
        Assert.True(escDuringPreedit.ForwardToIme);
        Assert.Equal(FfiVimMode.Insert, controller.VimMode);
        Assert.Equal("zh-CN-pinyin", switcher.CurrentId);
        Assert.Contains(escDuringPreedit.ImeActions, a => a.Kind == TsfImeActionKind.FlushImPreedit);

        var afterCommit = controller.OnImeCommit("你好");
        Assert.Contains(afterCommit.ImeActions, a => a.Kind == TsfImeActionKind.CommitText && a.Text == "你好");
        Assert.Contains(afterCommit.ImeActions, a => a.Kind == TsfImeActionKind.SetInputMethod && a.Text == "en-US");
        Assert.Contains(afterCommit.ImeActions, a => a.Kind == TsfImeActionKind.ExitVimInsertToNormal);
        Assert.Equal(FfiVimMode.Normal, controller.VimMode);
        Assert.Equal("en-US", switcher.CurrentId);
        Assert.Equal("zh-CN-pinyin", controller.Ime.SavedNonAsciiInputMethodId);

        var reenter = controller.HandleKey(new KeyInputEvent("a"));
        Assert.Equal(FfiVimMode.Insert, reenter.VimMode);
        Assert.Equal("zh-CN-pinyin", switcher.CurrentId);
        Assert.Null(controller.Ime.SavedNonAsciiInputMethodId);

        controller.Ime.OnPreeditStart();
        controller.Ime.OnPreeditChanged("世界", 2, 2);
        var ctrlBracket = controller.HandleKey(new KeyInputEvent("[", Ctrl: true));
        Assert.True(ctrlBracket.Consumed);
        Assert.Equal(FfiVimMode.Insert, controller.VimMode);
        Assert.Equal("zh-CN-pinyin", switcher.CurrentId);

        var ended = controller.OnImePreeditEnd();
        Assert.Contains(ended.ImeActions, a => a.Kind == TsfImeActionKind.CommitText && a.Text == "世界");
        Assert.Contains(ended.ImeActions, a => a.Kind == TsfImeActionKind.SetInputMethod && a.Text == "en-US");
        Assert.Equal(FfiVimMode.Normal, controller.VimMode);
        Assert.Equal("en-US", switcher.CurrentId);
    }

    [Fact]
    public void NonVimModesForwardPlainKeysToImeWhilePreeditIsActive()
    {
        var switcher = CreatePinyinSwitcher();
        using var defaultController = new TypicaKeymapController(FfiKeymapMode.Default, new TsfImeCoordinator(switcher));

        defaultController.Ime.OnPreeditStart();
        defaultController.Ime.OnPreeditChanged("zhong", 0, 5);

        var plainDuringPreedit = defaultController.HandleKey(new KeyInputEvent("w"));
        Assert.True(plainDuringPreedit.ForwardToIme);
        Assert.False(plainDuringPreedit.Consumed);
        Assert.Empty(plainDuringPreedit.Commands);

        var ctrlDuringPreedit = defaultController.HandleKey(new KeyInputEvent("s", Ctrl: true));
        Assert.False(ctrlDuringPreedit.ForwardToIme);
        Assert.Contains("item.save", ctrlDuringPreedit.Commands);

        defaultController.SetMode(FfiKeymapMode.Emacs);
        Assert.False(defaultController.Ime.HasActivePreedit);

        defaultController.Ime.OnPreeditStart();
        defaultController.Ime.OnPreeditChanged("wen", 0, 3);
        var emacsPlain = defaultController.HandleKey(new KeyInputEvent("x"));
        Assert.True(emacsPlain.ForwardToIme);
        Assert.Empty(emacsPlain.Commands);

        var flushed = defaultController.Ime.FlushPreeditSync();
        Assert.Contains(flushed, a => a.Kind == TsfImeActionKind.CommitText && a.Text == "wen");
        Assert.False(defaultController.Ime.HasActivePreedit);
    }

    [Fact]
    public void AsciiOnlyAndNoOpSwitchersSkipRedundantProfileSwitching()
    {
        var asciiSwitcher = InMemoryTsfInputMethodSwitcher.AsciiOnly("en-US");
        using var controller = new TypicaKeymapController(FfiKeymapMode.Vim, new TsfImeCoordinator(asciiSwitcher));

        controller.HandleKey(new KeyInputEvent("i"));
        controller.HandleKey(new KeyInputEvent("escape"));
        Assert.Null(controller.Ime.SavedNonAsciiInputMethodId);
        Assert.Empty(asciiSwitcher.SwitchHistory);

        controller.HandleKey(new KeyInputEvent("i"));
        Assert.Empty(asciiSwitcher.SwitchHistory);

        var noop = new NoOpTsfInputMethodSwitcher();
        Assert.Null(noop.CurrentInputMethod());
        Assert.Null(noop.AsciiInputMethodId());
        Assert.False(noop.SelectInputMethod("en-US"));
    }
}

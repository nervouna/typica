using Typica.Core.Ffi;

namespace Typica.Core.Editor;

public enum TsfImeBackend
{
    Win32Tsf,
    InMemory,
    NoOp
}

public sealed record TsfInputMethodDescriptor(
    string Id,
    string DisplayName,
    bool IsAscii,
    TsfImeBackend Backend
);

public interface ITsfInputMethodSwitcher
{
    TsfInputMethodDescriptor? CurrentInputMethod();
    string? AsciiInputMethodId();
    bool SelectInputMethod(string id);
}

public sealed class InMemoryTsfInputMethodSwitcher : ITsfInputMethodSwitcher
{
    private readonly object _lock = new();
    private string _currentId;
    private readonly string _asciiId;
    private readonly Dictionary<string, TsfInputMethodDescriptor> _available;
    private readonly List<string> _history = new();

    public InMemoryTsfInputMethodSwitcher(
        string initialId,
        string asciiId,
        IDictionary<string, TsfInputMethodDescriptor> available)
    {
        _currentId = initialId ?? throw new ArgumentNullException(nameof(initialId));
        _asciiId = asciiId ?? throw new ArgumentNullException(nameof(asciiId));
        _available = new Dictionary<string, TsfInputMethodDescriptor>(available, StringComparer.Ordinal);
    }

    public static InMemoryTsfInputMethodSwitcher AsciiOnly(string asciiId)
    {
        var profiles = new Dictionary<string, TsfInputMethodDescriptor>(StringComparer.Ordinal)
        {
            [asciiId] = new(asciiId, "English (US)", IsAscii: true, TsfImeBackend.InMemory)
        };
        return new InMemoryTsfInputMethodSwitcher(asciiId, asciiId, profiles);
    }

    public string CurrentId
    {
        get
        {
            lock (_lock)
            {
                return _currentId;
            }
        }
    }

    public IReadOnlyList<string> SwitchHistory
    {
        get
        {
            lock (_lock)
            {
                return _history.ToArray();
            }
        }
    }

    public TsfInputMethodDescriptor? CurrentInputMethod()
    {
        lock (_lock)
        {
            return _available.TryGetValue(_currentId, out var desc) ? desc : null;
        }
    }

    public string? AsciiInputMethodId() => _asciiId;

    public bool SelectInputMethod(string id)
    {
        lock (_lock)
        {
            if (!_available.ContainsKey(id))
            {
                return false;
            }
            _currentId = id;
            _history.Add(id);
            return true;
        }
    }
}

public sealed class NoOpTsfInputMethodSwitcher : ITsfInputMethodSwitcher
{
    public TsfInputMethodDescriptor? CurrentInputMethod() => null;

    public string? AsciiInputMethodId() => null;

    public bool SelectInputMethod(string id) => false;
}

public sealed record TsfPreeditState(
    bool Active,
    string Text,
    int CompositionStartUtf16,
    int CursorOffsetUtf16
)
{
    public static TsfPreeditState Empty { get; } = new(false, string.Empty, 0, 0);
}

public enum TsfImeActionKind
{
    CommitText,
    FlushImPreedit,
    SetInputMethod,
    ExitVimInsertToNormal
}

public sealed record TsfImeAction(TsfImeActionKind Kind, string? Text = null);

public enum TsfImeGuardDecision
{
    ForwardToIm,
    DeferLeaveInsert,
    PassToKeymap
}

public sealed record TsfImeKeyGuardResult(
    TsfImeGuardDecision Decision,
    IReadOnlyList<TsfImeAction> Actions
)
{
    public static TsfImeKeyGuardResult Forward { get; } =
        new(TsfImeGuardDecision.ForwardToIm, Array.Empty<TsfImeAction>());

    public static TsfImeKeyGuardResult Pass { get; } =
        new(TsfImeGuardDecision.PassToKeymap, Array.Empty<TsfImeAction>());
}

public sealed record KeyInputEvent(
    string Key,
    bool Ctrl = false,
    bool Alt = false,
    bool Shift = false,
    bool Meta = false
)
{
    public bool IsEscapeOrCtrlBracket =>
        string.Equals(Key, "escape", StringComparison.OrdinalIgnoreCase) ||
        string.Equals(Key, "esc", StringComparison.OrdinalIgnoreCase) ||
        (Ctrl && !Alt && !Meta && string.Equals(Key, "[", StringComparison.Ordinal));

    public FfiKeyModifiers ToFfiModifiers() => new(Ctrl, Alt, Shift, Meta);
}

public sealed class TsfImeCoordinator
{
    private readonly ITsfInputMethodSwitcher _switcher;
    private TsfPreeditState _preedit = TsfPreeditState.Empty;
    private string? _savedNonAsciiInputMethodId;
    private bool _pendingSwitchToAscii;
    private bool _pendingExitInsert;
    private bool _switchCompletedForDeferredExit;

    public TsfImeCoordinator(ITsfInputMethodSwitcher switcher)
    {
        _switcher = switcher ?? throw new ArgumentNullException(nameof(switcher));
    }

    public bool HasActivePreedit => _preedit.Active || !string.IsNullOrEmpty(_preedit.Text);

    public TsfPreeditState Preedit => _preedit;

    public string? SavedNonAsciiInputMethodId => _savedNonAsciiInputMethodId;

    public bool IsPendingLeaveInsert => _pendingExitInsert || _pendingSwitchToAscii;

    public void OnPreeditStart()
    {
        _preedit = _preedit with { Active = true };
        _switchCompletedForDeferredExit = false;
    }

    public void OnPreeditChanged(string text, int compositionStartUtf16, int cursorOffsetUtf16)
    {
        var next = text ?? string.Empty;
        var active = _preedit.Active || !string.IsNullOrEmpty(next);
        _preedit = new TsfPreeditState(active, next, Math.Max(0, compositionStartUtf16), Math.Max(0, cursorOffsetUtf16));
    }

    public IReadOnlyList<TsfImeAction> OnCommit(string text)
    {
        ClearPreeditState();
        var actions = new List<TsfImeAction>();
        if (!string.IsNullOrEmpty(text))
        {
            actions.Add(new TsfImeAction(TsfImeActionKind.CommitText, text));
        }
        FinishDeferredLeave(actions);
        return actions;
    }

    public IReadOnlyList<TsfImeAction> OnPreeditEnd()
    {
        var leftover = _preedit.Text;
        ClearPreeditState();
        var actions = new List<TsfImeAction>();
        if (!string.IsNullOrEmpty(leftover) && (_pendingSwitchToAscii || _pendingExitInsert))
        {
            actions.Add(new TsfImeAction(TsfImeActionKind.CommitText, leftover));
        }
        FinishDeferredLeave(actions);
        return actions;
    }

    public IReadOnlyList<TsfImeAction> FlushPreeditSync()
    {
        var text = _preedit.Text;
        ClearPreeditState();
        var actions = new List<TsfImeAction>();
        if (!string.IsNullOrEmpty(text))
        {
            actions.Add(new TsfImeAction(TsfImeActionKind.CommitText, text));
        }
        FinishDeferredLeave(actions);
        return actions;
    }

    public TsfImeKeyGuardResult GuardKey(KeyInputEvent keyEvent, FfiVimMode vimMode)
    {
        if (!HasActivePreedit)
        {
            return TsfImeKeyGuardResult.Pass;
        }
        if (vimMode == FfiVimMode.Insert && keyEvent.IsEscapeOrCtrlBracket)
        {
            _pendingSwitchToAscii = true;
            _pendingExitInsert = true;
            return new TsfImeKeyGuardResult(
                TsfImeGuardDecision.DeferLeaveInsert,
                [new TsfImeAction(TsfImeActionKind.FlushImPreedit)]);
        }
        if (!keyEvent.Meta && !keyEvent.Ctrl && !keyEvent.Alt)
        {
            return TsfImeKeyGuardResult.Forward;
        }
        return TsfImeKeyGuardResult.Pass;
    }

    public IReadOnlyList<TsfImeAction> HandleImeSignal(FfiImeSignal signal)
    {
        switch (signal)
        {
            case FfiImeSignal.SwitchToAsciiAndSave:
                if (_switchCompletedForDeferredExit)
                {
                    _switchCompletedForDeferredExit = false;
                    return Array.Empty<TsfImeAction>();
                }
                if (HasActivePreedit)
                {
                    _pendingSwitchToAscii = true;
                    return [new TsfImeAction(TsfImeActionKind.FlushImPreedit)];
                }
                var switchActions = new List<TsfImeAction>();
                SwitchToAsciiAndSaveInto(switchActions);
                return switchActions;

            case FfiImeSignal.RestoreSavedInputSource:
                _pendingSwitchToAscii = false;
                _pendingExitInsert = false;
                _switchCompletedForDeferredExit = false;
                var restoreActions = new List<TsfImeAction>();
                if (_savedNonAsciiInputMethodId is { } saved)
                {
                    _savedNonAsciiInputMethodId = null;
                    if (_switcher.SelectInputMethod(saved))
                    {
                        restoreActions.Add(new TsfImeAction(TsfImeActionKind.SetInputMethod, saved));
                    }
                }
                return restoreActions;

            default:
                return Array.Empty<TsfImeAction>();
        }
    }

    public void Reset()
    {
        ClearPreeditState();
        _savedNonAsciiInputMethodId = null;
        _pendingSwitchToAscii = false;
        _pendingExitInsert = false;
        _switchCompletedForDeferredExit = false;
    }

    private void ClearPreeditState()
    {
        _preedit = TsfPreeditState.Empty;
    }

    private void FinishDeferredLeave(List<TsfImeAction> actions)
    {
        var didSwitch = false;
        if (_pendingSwitchToAscii)
        {
            _pendingSwitchToAscii = false;
            SwitchToAsciiAndSaveInto(actions);
            didSwitch = true;
        }
        if (_pendingExitInsert)
        {
            _pendingExitInsert = false;
            _switchCompletedForDeferredExit = didSwitch;
            actions.Add(new TsfImeAction(TsfImeActionKind.ExitVimInsertToNormal));
        }
    }

    private void SwitchToAsciiAndSaveInto(List<TsfImeAction> actions)
    {
        var current = _switcher.CurrentInputMethod();
        if (current is null)
        {
            _savedNonAsciiInputMethodId = null;
            return;
        }
        if (current.IsAscii)
        {
            _savedNonAsciiInputMethodId = null;
            return;
        }
        _savedNonAsciiInputMethodId = current.Id;
        var asciiId = _switcher.AsciiInputMethodId();
        if (!string.IsNullOrEmpty(asciiId) &&
            !string.Equals(asciiId, current.Id, StringComparison.Ordinal) &&
            _switcher.SelectInputMethod(asciiId))
        {
            actions.Add(new TsfImeAction(TsfImeActionKind.SetInputMethod, asciiId));
        }
    }
}

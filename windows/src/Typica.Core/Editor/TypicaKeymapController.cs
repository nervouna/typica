using Typica.Core.Ffi;

namespace Typica.Core.Editor;

public sealed record KeyDispatchOutcome(
    IReadOnlyList<string> Commands,
    IReadOnlyList<FfiCommandInvocation> Invocations,
    bool Consumed,
    bool ForwardToIme,
    string? PendingHint,
    IReadOnlyList<TsfImeAction> ImeActions,
    FfiVimMode VimMode,
    string CommandBuffer
);

public sealed class TypicaKeymapController : IDisposable
{
    public const string DefaultOverridesJson = """
        {
          "version": 1,
          "imeAutoSwitch": true,
          "disabled": [],
          "global": [],
          "presets": {}
        }
        """;

    private readonly FfiKeymapEngine _engine;
    private readonly TsfImeCoordinator _ime;
    private WorkspaceStore? _boundStore;
    private string? _overridesJson;
    private bool _overridesAreLocallyApproved;
    private bool _disposed;

    public TypicaKeymapController(
        FfiKeymapMode mode,
        TsfImeCoordinator? ime = null,
        string? overridesJson = null,
        bool overridesLocallyApproved = true)
    {
        _engine = TypicaWorkspaceBridge.CreateKeymapEngine(mode);
        _ime = ime ?? new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher());
        if (!string.IsNullOrWhiteSpace(overridesJson))
        {
            SetRemoteOverridesJson(overridesJson, overridesLocallyApproved);
        }
    }

    public TsfImeCoordinator Ime => _ime;

    public FfiKeymapMode Mode => _engine.Mode();

    public string? OverridesJson => _overridesJson;

    public bool OverridesAreLocallyApproved => _overridesAreLocallyApproved;

    public FfiVimMode VimMode => _engine.VimMode();

    public string CommandBuffer => _engine.CommandBuffer();

    public void SetMode(FfiKeymapMode mode)
    {
        _engine.SetMode(mode);
        if (mode != FfiKeymapMode.Vim)
        {
            _ime.Reset();
        }
    }

    public void SetOverridesJson(string json)
    {
        _engine.SetOverridesJson(json);
        _overridesJson = json;
        _overridesAreLocallyApproved = true;
    }

    public void SetRemoteOverridesJson(string json, bool locallyApproved)
    {
        ArgumentNullException.ThrowIfNull(json);
        _engine.SetRemoteOverridesJson(json, locallyApproved);
        _overridesJson = json;
        _overridesAreLocallyApproved = locallyApproved;
    }

    public void ResetOverrides()
    {
        _engine.SetOverridesJson("{\"version\":1}");
        _overridesJson = null;
        _overridesAreLocallyApproved = false;
    }

    public void ApplySyncedConfig(FfiKeymapMode mode, string? overridesJson, bool locallyApproved = false)
    {
        SetMode(mode);
        var trimmed = overridesJson?.Trim();
        if (string.IsNullOrEmpty(trimmed) || string.Equals(trimmed, "null", StringComparison.Ordinal))
        {
            ResetOverrides();
            return;
        }
        SetRemoteOverridesJson(trimmed, locallyApproved);
    }

    public void BindToStore(WorkspaceStore store)
    {
        ArgumentNullException.ThrowIfNull(store);
        if (_boundStore is not null)
        {
            _boundStore.KeymapChanged -= OnStoreKeymapChanged;
        }
        _boundStore = store;
        store.KeymapChanged += OnStoreKeymapChanged;
        ApplyFromStoreSafely(store.KeymapMode, store.KeymapOverridesJson, store.IsActiveKeymapOverridesLocallyApproved);
    }

    private void OnStoreKeymapChanged(FfiKeymapMode mode, string? overridesJson)
    {
        if (_disposed)
        {
            return;
        }
        var locallyApproved = _boundStore?.IsActiveKeymapOverridesLocallyApproved ?? false;
        ApplyFromStoreSafely(mode, overridesJson, locallyApproved);
    }

    private void ApplyFromStoreSafely(FfiKeymapMode mode, string? overridesJson, bool locallyApproved)
    {
        try
        {
            ApplySyncedConfig(mode, overridesJson, locallyApproved);
        }
        catch
        {
            SetMode(mode);
        }
    }

    public KeyDispatchOutcome HandleKey(KeyInputEvent keyEvent)
    {
        ArgumentNullException.ThrowIfNull(keyEvent);

        if (_engine.Mode() == FfiKeymapMode.Vim)
        {
            var guard = _ime.GuardKey(keyEvent, _engine.VimMode());
            switch (guard.Decision)
            {
                case TsfImeGuardDecision.ForwardToIm:
                    return new KeyDispatchOutcome(
                        Array.Empty<string>(),
                        Array.Empty<FfiCommandInvocation>(),
                        Consumed: false,
                        ForwardToIme: true,
                        PendingHint: null,
                        ImeActions: Array.Empty<TsfImeAction>(),
                        VimMode: _engine.VimMode(),
                        CommandBuffer: _engine.CommandBuffer());

                case TsfImeGuardDecision.DeferLeaveInsert:
                    return new KeyDispatchOutcome(
                        Array.Empty<string>(),
                        Array.Empty<FfiCommandInvocation>(),
                        Consumed: true,
                        ForwardToIme: true,
                        PendingHint: null,
                        ImeActions: guard.Actions,
                        VimMode: _engine.VimMode(),
                        CommandBuffer: _engine.CommandBuffer());
            }
        }
        else if (_ime.HasActivePreedit && !keyEvent.Ctrl && !keyEvent.Alt && !keyEvent.Meta)
        {
            return new KeyDispatchOutcome(
                Array.Empty<string>(),
                Array.Empty<FfiCommandInvocation>(),
                Consumed: false,
                ForwardToIme: true,
                PendingHint: null,
                ImeActions: Array.Empty<TsfImeAction>(),
                VimMode: _engine.VimMode(),
                CommandBuffer: _engine.CommandBuffer());
        }

        return DispatchToKeymap(keyEvent);
    }

    public KeyDispatchOutcome OnImeCommit(string text)
    {
        var actions = _ime.OnCommit(text);
        return ApplyPostImeActions(actions);
    }

    public KeyDispatchOutcome OnImePreeditEnd()
    {
        var actions = _ime.OnPreeditEnd();
        return ApplyPostImeActions(actions);
    }

    private KeyDispatchOutcome ApplyPostImeActions(IReadOnlyList<TsfImeAction> actions)
    {
        var commands = new List<string>();
        var invocations = new List<FfiCommandInvocation>();
        var imeActions = new List<TsfImeAction>(actions);
        var shouldExitInsert = actions.Any(a => a.Kind == TsfImeActionKind.ExitVimInsertToNormal);

        if (shouldExitInsert &&
            _engine.Mode() == FfiKeymapMode.Vim &&
            _engine.VimMode() == FfiVimMode.Insert)
        {
            var outcome = DispatchToKeymap(new KeyInputEvent("escape"));
            commands.AddRange(outcome.Commands);
            invocations.AddRange(outcome.Invocations);
            foreach (var act in outcome.ImeActions)
            {
                if (!imeActions.Contains(act))
                {
                    imeActions.Add(act);
                }
            }
        }

        return new KeyDispatchOutcome(
            commands,
            invocations,
            Consumed: false,
            ForwardToIme: false,
            PendingHint: null,
            ImeActions: imeActions,
            VimMode: _engine.VimMode(),
            CommandBuffer: _engine.CommandBuffer());
    }

    private KeyDispatchOutcome DispatchToKeymap(KeyInputEvent keyEvent)
    {
        var output = _engine.ProcessKey(keyEvent.Key, keyEvent.ToFfiModifiers());
        var imeActions = new List<TsfImeAction>();
        if (output.ImeSignal is { } signal)
        {
            imeActions.AddRange(_ime.HandleImeSignal(signal));
        }

        return new KeyDispatchOutcome(
            output.Commands,
            output.Invocations,
            output.Consumed,
            ForwardToIme: false,
            output.PendingHint,
            imeActions,
            output.VimMode,
            output.CommandBuffer);
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        if (_boundStore is not null)
        {
            _boundStore.KeymapChanged -= OnStoreKeymapChanged;
            _boundStore = null;
        }
        _engine.Dispose();
    }
}

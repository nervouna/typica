using System.Globalization;
using System.Text.Json;
using Typica.Core.Ffi;

namespace Typica.Core.Editor;

public readonly record struct Utf16Range(int Start, int Length)
{
    public int End => Start + Length;
}

public interface ITypicaTextBuffer
{
    string BufferText { get; }
    Utf16Range SelectedUtf16Range { get; set; }
    void ReplaceUtf16Range(Utf16Range range, string replacement);
    bool PerformUndo();
    bool PerformRedo();
    void CopyToClipboard(string text);
    string? PasteFromClipboard();
    void ScrollPage(int direction);
    void RecenterCursor();
    void SelectAllText();
}

public sealed class TestableTextBuffer : ITypicaTextBuffer
{
    private readonly record struct UndoSnapshot(string Text, Utf16Range Selection);

    private readonly Stack<UndoSnapshot> _undoStack = new();
    private readonly Stack<UndoSnapshot> _redoStack = new();
    private string _text;

    public TestableTextBuffer(string initialText = "", Utf16Range? selection = null)
    {
        _text = initialText ?? string.Empty;
        SelectedUtf16Range = selection ?? new Utf16Range(0, 0);
    }

    public string BufferText => _text;

    public Utf16Range SelectedUtf16Range { get; set; }

    public string? Clipboard { get; private set; }

    public List<int> ScrollEvents { get; } = new();

    public int RecenterCount { get; private set; }

    public void Reset(string text, Utf16Range? selection = null)
    {
        _undoStack.Clear();
        _redoStack.Clear();
        _text = text ?? string.Empty;
        SelectedUtf16Range = selection ?? new Utf16Range(0, 0);
    }

    public void ReplaceUtf16Range(Utf16Range range, string replacement)
    {
        var safeStart = Math.Clamp(range.Start, 0, _text.Length);
        var safeLength = Math.Clamp(range.Length, 0, _text.Length - safeStart);
        _undoStack.Push(new UndoSnapshot(_text, SelectedUtf16Range));
        _redoStack.Clear();

        var next = string.Concat(_text.AsSpan(0, safeStart), replacement, _text.AsSpan(safeStart + safeLength));
        _text = next;
        SelectedUtf16Range = new Utf16Range(Math.Min(safeStart + replacement.Length, next.Length), 0);
    }

    public bool PerformUndo()
    {
        if (_undoStack.Count == 0)
        {
            return false;
        }
        _redoStack.Push(new UndoSnapshot(_text, SelectedUtf16Range));
        var prev = _undoStack.Pop();
        _text = prev.Text;
        SelectedUtf16Range = prev.Selection;
        return true;
    }

    public bool PerformRedo()
    {
        if (_redoStack.Count == 0)
        {
            return false;
        }
        _undoStack.Push(new UndoSnapshot(_text, SelectedUtf16Range));
        var next = _redoStack.Pop();
        _text = next.Text;
        SelectedUtf16Range = next.Selection;
        return true;
    }

    public void CopyToClipboard(string text) => Clipboard = text;

    public string? PasteFromClipboard() => Clipboard;

    public void ScrollPage(int direction) => ScrollEvents.Add(direction);

    public void RecenterCursor() => RecenterCount++;

    public void SelectAllText() => SelectedUtf16Range = new Utf16Range(0, _text.Length);
}

public sealed class TypicaEditingCommandExecutor
{
    private readonly record struct RegisterValue(string Text, bool Linewise);

    private readonly record struct YankSequenceState(Utf16Range Range, string Text, int ExpectedCursor);

    private sealed record RepeatableEdit(
        FfiCommandInvocation Invocation,
        int DeletedBeforeInsert,
        int DeletedAfterInsert,
        string? InsertedText
    );

    private sealed record InsertRecordingSession(
        FfiCommandInvocation EntryInvocation,
        bool IsMutatingEntry,
        string StartBuffer,
        int StartLocation
    );

    private static readonly IReadOnlyDictionary<string, (FfiVimOperator Op, FfiCommandTarget Target)> DirectLineOperators =
        new Dictionary<string, (FfiVimOperator, FfiCommandTarget)>(StringComparer.Ordinal)
        {
            ["vim.delete_line"] = (FfiVimOperator.Delete, new FfiCommandTarget.Line()),
            ["vim.delete_to_line_end"] = (FfiVimOperator.Delete, new FfiCommandTarget.Motion(new FfiVimMotion.LineEnd())),
            ["vim.change_line"] = (FfiVimOperator.Change, new FfiCommandTarget.Line()),
            ["vim.change_to_line_end"] = (FfiVimOperator.Change, new FfiCommandTarget.Motion(new FfiVimMotion.LineEnd())),
            ["vim.yank_line"] = (FfiVimOperator.Yank, new FfiCommandTarget.Line()),
            ["vim.indent_line"] = (FfiVimOperator.Indent, new FfiCommandTarget.Line()),
            ["vim.outdent_line"] = (FfiVimOperator.Outdent, new FfiCommandTarget.Line()),
        };

    private static readonly IReadOnlyDictionary<string, FfiVimOperator> DirectMotionOperators =
        new Dictionary<string, FfiVimOperator>(StringComparer.Ordinal)
        {
            ["vim.delete_motion"] = FfiVimOperator.Delete,
            ["vim.change_motion"] = FfiVimOperator.Change,
            ["vim.yank_motion"] = FfiVimOperator.Yank,
            ["vim.indent_motion"] = FfiVimOperator.Indent,
            ["vim.outdent_motion"] = FfiVimOperator.Outdent,
        };

    private readonly Dictionary<string, RegisterValue> _registers = new(StringComparer.Ordinal);
    private readonly List<string> _killRing = new();
    private readonly List<int> _markRing = new();
    private readonly Action<string> _onWorkspaceCommand;

    private bool _isMarkActive;
    private int? _visualAnchor;
    private int? _visualHead;
    private (string Ch, bool Forward, bool Till)? _lastFindChar;
    private RepeatableEdit? _lastRepeatableEdit;
    private InsertRecordingSession? _pendingInsertSession;
    private bool _isReplayingRepeat;
    private YankSequenceState? _lastYankState;

    public TypicaEditingCommandExecutor(Action<string>? onWorkspaceCommand = null)
    {
        _onWorkspaceCommand = onWorkspaceCommand ?? (_ => { });
    }

    public FfiCommandInvocation? LastInvocation { get; private set; }

    public KeyDispatchOutcome HandleKey(
        KeyInputEvent keyEvent,
        TypicaKeymapController controller,
        ITypicaTextBuffer target)
    {
        ArgumentNullException.ThrowIfNull(keyEvent);
        ArgumentNullException.ThrowIfNull(controller);
        ArgumentNullException.ThrowIfNull(target);

        var prevVimMode = controller.VimMode;
        var outcome = controller.HandleKey(keyEvent);
        if (outcome.ForwardToIme || outcome.Invocations.Count == 0)
        {
            _lastYankState = null;
            return outcome;
        }

        ExecuteAll(outcome.Invocations, target, controller.Mode, prevVimMode, outcome.VimMode);
        return outcome;
    }

    public void InvalidateYankSequence() => _lastYankState = null;

    public void ExecuteAll(
        IReadOnlyList<FfiCommandInvocation> invocations,
        ITypicaTextBuffer target,
        FfiKeymapMode keymapMode = FfiKeymapMode.Vim,
        FfiVimMode previousVimMode = FfiVimMode.Normal,
        FfiVimMode vimMode = FfiVimMode.Normal)
    {
        foreach (var inv in invocations)
        {
            Execute(inv, target, keymapMode, previousVimMode, vimMode);
        }
    }

    public void Execute(
        FfiCommandInvocation invocation,
        ITypicaTextBuffer target,
        FfiKeymapMode keymapMode = FfiKeymapMode.Vim,
        FfiVimMode previousVimMode = FfiVimMode.Normal,
        FfiVimMode vimMode = FfiVimMode.Normal)
    {
        LastInvocation = invocation;
        var parsedArgs = ParseArgsJson(invocation.ArgsJson);
        var count = Math.Max(1, (int)invocation.Count);
        var commandId = invocation.CommandId;

        if (!string.Equals(commandId, "emacs.yank_pop", StringComparison.Ordinal))
        {
            _lastYankState = null;
        }

        if (IsWorkspaceOrExternalCommand(commandId))
        {
            if (commandId is "vim.search_next" or "vim.search_prev")
            {
                for (var i = 0; i < count; i++)
                {
                    _onWorkspaceCommand(commandId);
                }
            }
            else
            {
                _onWorkspaceCommand(commandId);
            }
            return;
        }

        TrackLastFindChar(invocation, commandId);

        if (keymapMode != FfiKeymapMode.Vim)
        {
            _pendingInsertSession = null;
        }

        if (ResolveOperatorInvocation(invocation, previousVimMode) is { } resolvedOperator)
        {
            var (op, resolvedInvocation) = resolvedOperator;
            var applied = ExecuteOperator(op, resolvedInvocation, count, target, previousVimMode);
            if (applied && op != FfiVimOperator.Yank && !_isReplayingRepeat)
            {
                _lastRepeatableEdit = new RepeatableEdit(
                    resolvedInvocation,
                    0,
                    0,
                    op == FfiVimOperator.Change ? string.Empty : null);
                if (op == FfiVimOperator.Change)
                {
                    BeginInsertRecording(resolvedInvocation, isMutatingEntry: true, keymapMode, target);
                }
            }
            ClearVisualSelection();
            return;
        }

        switch (commandId)
        {
            case "vim.enter_normal":
            case "editor.cancel":
                if (previousVimMode == FfiVimMode.Insert)
                {
                    FinishInsertRecording(target);
                    RetreatCursorAfterLeavingInsert(target);
                }
                else
                {
                    target.SelectedUtf16Range = new Utf16Range(target.SelectedUtf16Range.Start, 0);
                }
                ClearVisualSelection();
                break;

            case "vim.enter_insert":
                ClearVisualSelection();
                target.SelectedUtf16Range = new Utf16Range(target.SelectedUtf16Range.Start, 0);
                BeginInsertRecording(invocation, isMutatingEntry: false, keymapMode, target);
                break;

            case "vim.enter_insert_after":
            {
                ClearVisualSelection();
                var text = target.BufferText;
                var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
                var line = LineContentRange(text, loc);
                var nextLoc = loc < line.End ? NextElementEnd(text, loc) : loc;
                target.SelectedUtf16Range = new Utf16Range(nextLoc, 0);
                BeginInsertRecording(invocation, isMutatingEntry: false, keymapMode, target);
                break;
            }

            case "vim.enter_insert_line_start":
            {
                ClearVisualSelection();
                var loc = FirstNonBlankLocation(target.BufferText, target.SelectedUtf16Range.Start);
                target.SelectedUtf16Range = new Utf16Range(loc, 0);
                BeginInsertRecording(invocation, isMutatingEntry: false, keymapMode, target);
                break;
            }

            case "vim.enter_insert_line_end":
            {
                ClearVisualSelection();
                var line = LineContentRange(target.BufferText, target.SelectedUtf16Range.Start);
                target.SelectedUtf16Range = new Utf16Range(line.End, 0);
                BeginInsertRecording(invocation, isMutatingEntry: false, keymapMode, target);
                break;
            }

            case "vim.open_line_below":
            {
                if (!_isReplayingRepeat)
                {
                    _lastRepeatableEdit = new RepeatableEdit(invocation, 0, 0, string.Empty);
                }
                ClearVisualSelection();
                var line = LineContentRange(target.BufferText, target.SelectedUtf16Range.Start);
                target.ReplaceUtf16Range(new Utf16Range(line.End, 0), "\n");
                target.SelectedUtf16Range = new Utf16Range(line.End + 1, 0);
                BeginInsertRecording(invocation, isMutatingEntry: true, keymapMode, target);
                break;
            }

            case "vim.open_line_above":
            {
                if (!_isReplayingRepeat)
                {
                    _lastRepeatableEdit = new RepeatableEdit(invocation, 0, 0, string.Empty);
                }
                ClearVisualSelection();
                var line = LineContentRange(target.BufferText, target.SelectedUtf16Range.Start);
                target.ReplaceUtf16Range(new Utf16Range(line.Start, 0), "\n");
                target.SelectedUtf16Range = new Utf16Range(line.Start, 0);
                BeginInsertRecording(invocation, isMutatingEntry: true, keymapMode, target);
                break;
            }

            case "vim.enter_visual":
            {
                var text = target.BufferText;
                if (invocation.Target is FfiCommandTarget.TextObject to &&
                    ResolveTextObjectRange(to.Value, text, target.SelectedUtf16Range.Start, count) is { } range)
                {
                    _visualAnchor = range.Start;
                    _visualHead = range.End > range.Start
                        ? RetreatComposedChars(text, range.End, 1, range.Start)
                        : range.Start;
                    target.SelectedUtf16Range = range;
                }
                else if ((previousVimMode == FfiVimMode.Visual || previousVimMode == FfiVimMode.VisualLine) &&
                         _visualAnchor is { } anchor && _visualHead is { } head)
                {
                    target.SelectedUtf16Range = InclusiveVisualRange(anchor, head, text);
                }
                else
                {
                    var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
                    _visualAnchor = loc;
                    _visualHead = loc;
                    var len = loc < text.Length ? NextElementEnd(text, loc) - loc : 0;
                    target.SelectedUtf16Range = new Utf16Range(loc, len);
                }
                break;
            }

            case "vim.enter_visual_line":
            {
                var text = target.BufferText;
                var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
                if ((previousVimMode == FfiVimMode.Visual || previousVimMode == FfiVimMode.VisualLine) &&
                    _visualAnchor is { } anchor && _visualHead is { } head)
                {
                    target.SelectedUtf16Range = LinewiseVisualRange(anchor, head, text);
                }
                else
                {
                    _visualAnchor = loc;
                    _visualHead = loc;
                    target.SelectedUtf16Range = FullLineRange(text, loc);
                }
                break;
            }

            case "vim.enter_command":
                break;

            case "vim.ex_command":
                HandleExCommand(invocation.TextArg ?? string.Empty, parsedArgs, target);
                break;

            case "vim.delete_char":
            {
                RecordNonInsertRepeatable(invocation);
                var text = target.BufferText;
                var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
                var line = LineContentRange(text, loc);
                var end = AdvanceComposedChars(text, loc, count, line.End);
                if (end > loc)
                {
                    var deleted = text[loc..end];
                    StoreRegister(invocation.Register, new RegisterValue(deleted, Linewise: false), target);
                    target.ReplaceUtf16Range(new Utf16Range(loc, end - loc), string.Empty);
                    target.SelectedUtf16Range = new Utf16Range(Math.Min(loc, target.BufferText.Length), 0);
                }
                break;
            }

            case "vim.delete_char_backward":
            {
                RecordNonInsertRepeatable(invocation);
                var text = target.BufferText;
                var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
                var line = LineContentRange(text, loc);
                var start = RetreatComposedChars(text, loc, count, line.Start);
                if (loc > start)
                {
                    var deleted = text[start..loc];
                    StoreRegister(invocation.Register, new RegisterValue(deleted, Linewise: false), target);
                    target.ReplaceUtf16Range(new Utf16Range(start, loc - start), string.Empty);
                    target.SelectedUtf16Range = new Utf16Range(start, 0);
                }
                break;
            }

            case "vim.replace_char":
            {
                if (string.IsNullOrEmpty(invocation.CharArg))
                {
                    return;
                }
                RecordNonInsertRepeatable(invocation);
                var text = target.BufferText;
                var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
                var line = LineContentRange(text, loc);
                var end = AdvanceComposedChars(text, loc, count, line.End);
                if (end > loc)
                {
                    var repl = string.Concat(Enumerable.Repeat(invocation.CharArg, count));
                    target.ReplaceUtf16Range(new Utf16Range(loc, end - loc), repl);
                    target.SelectedUtf16Range = new Utf16Range(loc, 0);
                }
                break;
            }

            case "vim.put_after":
                RecordNonInsertRepeatable(invocation);
                PutFromRegister(invocation, after: true, target);
                break;

            case "vim.put_before":
                RecordNonInsertRepeatable(invocation);
                PutFromRegister(invocation, after: false, target);
                break;

            case "vim.join_lines":
                RecordNonInsertRepeatable(invocation);
                JoinLines(count, target);
                break;

            case "vim.repeat_last":
                if (_lastRepeatableEdit is { } last)
                {
                    ReplayRepeatableEdit(last, count, invocation.Count > 1, target, keymapMode, previousVimMode, vimMode);
                }
                break;

            case "vim.undo":
            case "editor.undo":
            case "emacs.undo":
                for (var i = 0; i < count; i++)
                {
                    target.PerformUndo();
                }
                break;

            case "vim.redo":
            case "editor.redo":
                for (var i = 0; i < count; i++)
                {
                    target.PerformRedo();
                }
                break;

            case "editor.select_all":
                target.SelectAllText();
                break;

            case "editor.copy":
                if (target.SelectedUtf16Range.Length > 0)
                {
                    var sel = ClampRange(target.SelectedUtf16Range, target.BufferText.Length);
                    target.CopyToClipboard(target.BufferText.Substring(sel.Start, sel.Length));
                }
                break;

            case "editor.cut":
                if (target.SelectedUtf16Range.Length > 0)
                {
                    var sel = ClampRange(target.SelectedUtf16Range, target.BufferText.Length);
                    target.CopyToClipboard(target.BufferText.Substring(sel.Start, sel.Length));
                    target.ReplaceUtf16Range(sel, string.Empty);
                }
                break;

            case "editor.paste":
                if (target.PasteFromClipboard() is { } pasted)
                {
                    target.ReplaceUtf16Range(target.SelectedUtf16Range, pasted);
                }
                break;

            case "editor.insert_newline":
                target.ReplaceUtf16Range(target.SelectedUtf16Range, "\n");
                break;

            case "editor.delete_backward":
            {
                var sel = target.SelectedUtf16Range;
                if (sel.Length > 0)
                {
                    target.ReplaceUtf16Range(sel, string.Empty);
                }
                else if (sel.Start > 0)
                {
                    var start = RetreatComposedChars(target.BufferText, sel.Start, 1, 0);
                    target.ReplaceUtf16Range(new Utf16Range(start, sel.Start - start), string.Empty);
                }
                break;
            }

            case "editor.delete_forward":
            case "emacs.delete_forward_char":
            {
                var sel = target.SelectedUtf16Range;
                if (sel.Length > 0)
                {
                    target.ReplaceUtf16Range(sel, string.Empty);
                }
                else if (sel.Start < target.BufferText.Length)
                {
                    var end = AdvanceComposedChars(target.BufferText, sel.Start, count, target.BufferText.Length);
                    target.ReplaceUtf16Range(new Utf16Range(sel.Start, end - sel.Start), string.Empty);
                }
                break;
            }

            case "editor.indent":
                IndentLines(target.SelectedUtf16Range, indent: true, count, target);
                break;

            case "editor.outdent":
                IndentLines(target.SelectedUtf16Range, indent: false, count, target);
                break;

            case "editor.toggle_bold":
                WrapSelection("**", "**", target);
                break;

            case "editor.toggle_italic":
                WrapSelection("*", "*", target);
                break;

            case "editor.toggle_code":
                WrapSelection("`", "`", target);
                break;

            case "editor.insert_link":
                if (parsedArgs is not null &&
                    parsedArgs.TryGetValue("text", out var linkText) &&
                    parsedArgs.TryGetValue("url", out var linkUrl))
                {
                    target.ReplaceUtf16Range(target.SelectedUtf16Range, $"[{linkText}]({linkUrl})");
                }
                else
                {
                    WrapSelection("[", "](url)", target);
                }
                break;

            case "emacs.set_mark":
                _markRing.Add(target.SelectedUtf16Range.Start);
                if (_markRing.Count > 16)
                {
                    _markRing.RemoveAt(0);
                }
                _isMarkActive = true;
                break;

            case "emacs.pop_mark":
                if (_markRing.Count > 0)
                {
                    var popped = _markRing[^1];
                    _markRing.RemoveAt(_markRing.Count - 1);
                    target.SelectedUtf16Range = new Utf16Range(Math.Min(popped, target.BufferText.Length), 0);
                }
                if (_markRing.Count == 0)
                {
                    _isMarkActive = false;
                }
                break;

            case "emacs.exchange_point_and_mark":
                if (_markRing.Count > 0)
                {
                    var mark = _markRing[^1];
                    _markRing[^1] = target.SelectedUtf16Range.Start;
                    target.SelectedUtf16Range = new Utf16Range(Math.Min(mark, target.BufferText.Length), 0);
                    _isMarkActive = true;
                }
                break;

            case "emacs.keyboard_quit":
                _isMarkActive = false;
                target.SelectedUtf16Range = new Utf16Range(target.SelectedUtf16Range.Start, 0);
                break;

            case "emacs.kill_line":
            {
                var text = target.BufferText;
                var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
                var line = LineContentRange(text, loc);
                Utf16Range killRange;
                if (loc < line.End)
                {
                    killRange = new Utf16Range(loc, line.End - loc);
                }
                else if (line.End < text.Length)
                {
                    killRange = new Utf16Range(loc, 1);
                }
                else
                {
                    killRange = new Utf16Range(loc, 0);
                }

                if (killRange.Length > 0)
                {
                    var killed = text.Substring(killRange.Start, killRange.Length);
                    _killRing.Add(killed);
                    target.CopyToClipboard(killed);
                    target.ReplaceUtf16Range(killRange, string.Empty);
                    target.SelectedUtf16Range = new Utf16Range(loc, 0);
                }
                break;
            }

            case "emacs.kill_region":
                if (EmacsActiveRegion(target) is { Length: > 0 } killRegion)
                {
                    var killed = target.BufferText.Substring(killRegion.Start, killRegion.Length);
                    _killRing.Add(killed);
                    target.CopyToClipboard(killed);
                    target.ReplaceUtf16Range(killRegion, string.Empty);
                    _isMarkActive = false;
                }
                break;

            case "emacs.copy_region":
                if (EmacsActiveRegion(target) is { Length: > 0 } copyRegion)
                {
                    var copied = target.BufferText.Substring(copyRegion.Start, copyRegion.Length);
                    _killRing.Add(copied);
                    target.CopyToClipboard(copied);
                    _isMarkActive = false;
                }
                break;

            case "emacs.yank":
            {
                var text = _killRing.Count > 0 ? _killRing[^1] : target.PasteFromClipboard();
                if (text is not null)
                {
                    var sel = ClampRange(target.SelectedUtf16Range, target.BufferText.Length);
                    target.ReplaceUtf16Range(sel, text);
                    var cursorAfter = Math.Min(sel.Start + text.Length, target.BufferText.Length);
                    _lastYankState = new YankSequenceState(new Utf16Range(sel.Start, text.Length), text, cursorAfter);
                }
                break;
            }

            case "emacs.yank_pop":
                if (_killRing.Count > 1 && IsLastYankValid(target, out var lastYank))
                {
                    var rotated = _killRing[^1];
                    _killRing.RemoveAt(_killRing.Count - 1);
                    _killRing.Insert(0, rotated);
                    var next = _killRing[^1];
                    target.ReplaceUtf16Range(lastYank.Range, next);
                    var cursorAfter = Math.Min(lastYank.Range.Start + next.Length, target.BufferText.Length);
                    _lastYankState = new YankSequenceState(new Utf16Range(lastYank.Range.Start, next.Length), next, cursorAfter);
                }
                else
                {
                    _lastYankState = null;
                }
                break;

            case "editor.page_up":
            case "emacs.scroll_down":
                target.ScrollPage(-count);
                break;

            case "editor.page_down":
            case "emacs.scroll_up":
                target.ScrollPage(count);
                break;

            case "emacs.recenter":
                target.RecenterCursor();
                break;

            default:
                if (ResolveMotion(invocation, parsedArgs) is { } motion)
                {
                    var text = target.BufferText;
                    var baseLoc = (vimMode == FfiVimMode.Visual || vimMode == FfiVimMode.VisualLine)
                        ? (_visualHead ?? target.SelectedUtf16Range.Start)
                        : target.SelectedUtf16Range.Start;
                    var currentLoc = Math.Clamp(baseLoc, 0, text.Length);
                    var newLoc = MoveLocation(
                        currentLoc,
                        motion,
                        count,
                        text,
                        clampToLineEnd: keymapMode == FfiKeymapMode.Vim && vimMode == FfiVimMode.Normal);

                    if (vimMode == FfiVimMode.Visual && _visualAnchor is { } va)
                    {
                        _visualHead = newLoc;
                        target.SelectedUtf16Range = InclusiveVisualRange(va, newLoc, text);
                    }
                    else if (vimMode == FfiVimMode.VisualLine && _visualAnchor is { } vla)
                    {
                        _visualHead = newLoc;
                        target.SelectedUtf16Range = LinewiseVisualRange(vla, newLoc, text);
                    }
                    else
                    {
                        target.SelectedUtf16Range = new Utf16Range(newLoc, 0);
                    }
                }
                else if (parsedArgs is not null && parsedArgs.TryGetValue("text", out var textArg))
                {
                    target.ReplaceUtf16Range(target.SelectedUtf16Range, textArg);
                }
                break;
        }
    }

    private bool ExecuteOperator(
        FfiVimOperator op,
        FfiCommandInvocation invocation,
        int count,
        ITypicaTextBuffer target,
        FfiVimMode previousVimMode)
    {
        var text = target.BufferText;
        Utf16Range targetRange;
        bool linewise;

        if ((previousVimMode == FfiVimMode.Visual || previousVimMode == FfiVimMode.VisualLine) &&
            target.SelectedUtf16Range.Length > 0 &&
            invocation.Target is null or FfiCommandTarget.Line)
        {
            targetRange = ClampRange(target.SelectedUtf16Range, text.Length);
            linewise = previousVimMode == FfiVimMode.VisualLine;
        }
        else if (invocation.Target is FfiCommandTarget.Line)
        {
            targetRange = LineSpanRange(text, target.SelectedUtf16Range.Start, count);
            linewise = true;
        }
        else if (invocation.Target is FfiCommandTarget.TextObject to)
        {
            if (ResolveTextObjectRange(to.Value, text, target.SelectedUtf16Range.Start, count) is not { } objRange)
            {
                return false;
            }
            targetRange = objRange;
            linewise = to.Value.Kind == FfiTextObjectKind.Paragraph;
        }
        else if (invocation.Target is FfiCommandTarget.Motion m)
        {
            var start = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
            var resolved = ResolveOperatorMotionRange(m.Value, op, count, text, start);
            targetRange = resolved.Range;
            linewise = resolved.Linewise;
        }
        else
        {
            return false;
        }

        if (targetRange.Length == 0 && op != FfiVimOperator.Indent && op != FfiVimOperator.Outdent)
        {
            return false;
        }

        switch (op)
        {
            case FfiVimOperator.Yank:
            {
                var yanked = text.Substring(targetRange.Start, targetRange.Length);
                StoreRegister(invocation.Register, new RegisterValue(yanked, linewise), target);
                target.SelectedUtf16Range = new Utf16Range(targetRange.Start, 0);
                return true;
            }

            case FfiVimOperator.Delete:
            case FfiVimOperator.Change:
            {
                var deleted = text.Substring(targetRange.Start, targetRange.Length);
                StoreRegister(invocation.Register, new RegisterValue(deleted, linewise), target);
                var replacement = (linewise && op == FfiVimOperator.Change && deleted.EndsWith('\n')) ? "\n" : string.Empty;
                target.ReplaceUtf16Range(targetRange, replacement);
                target.SelectedUtf16Range = new Utf16Range(Math.Min(targetRange.Start, target.BufferText.Length), 0);
                return true;
            }

            case FfiVimOperator.Indent:
                IndentLines(targetRange, indent: true, 1, target);
                return true;

            case FfiVimOperator.Outdent:
                IndentLines(targetRange, indent: false, 1, target);
                return true;

            default:
                return false;
        }
    }

    private void TrackLastFindChar(FfiCommandInvocation invocation, string commandId)
    {
        if (invocation.CharArg is { } ch &&
            (commandId is "vim.find_char_forward" or "vim.find_char_backward" or "vim.till_char_forward" or "vim.till_char_backward"))
        {
            _lastFindChar = (
                ch,
                commandId is "vim.find_char_forward" or "vim.till_char_forward",
                commandId is "vim.till_char_forward" or "vim.till_char_backward");
        }
        else if (invocation.Target is FfiCommandTarget.Motion motionTarget)
        {
            switch (motionTarget.Value)
            {
                case FfiVimMotion.FindCharForward f:
                    _lastFindChar = (f.Ch, true, false);
                    break;
                case FfiVimMotion.FindCharBackward b:
                    _lastFindChar = (b.Ch, false, false);
                    break;
                case FfiVimMotion.TillCharForward tf:
                    _lastFindChar = (tf.Ch, true, true);
                    break;
                case FfiVimMotion.TillCharBackward tb:
                    _lastFindChar = (tb.Ch, false, true);
                    break;
            }
        }
    }

    private void ClearVisualSelection()
    {
        _visualAnchor = null;
        _visualHead = null;
    }

    private static bool IsWorkspaceOrExternalCommand(string commandId)
    {
        if (commandId.StartsWith("nav.", StringComparison.Ordinal) ||
            commandId.StartsWith("item.", StringComparison.Ordinal) ||
            commandId.StartsWith("sync.", StringComparison.Ordinal) ||
            commandId.StartsWith("app.", StringComparison.Ordinal))
        {
            return true;
        }

        return commandId is
            "editor.toggle_preview" or
            "editor.toggle_split" or
            "editor.find" or
            "editor.find_next" or
            "editor.find_prev" or
            "editor.replace" or
            "emacs.isearch_forward" or
            "emacs.isearch_backward" or
            "emacs.execute_extended_command" or
            "emacs.save_buffer" or
            "emacs.find_file" or
            "emacs.switch_buffer" or
            "emacs.kill_buffer" or
            "emacs.split_window_below" or
            "emacs.split_window_right" or
            "emacs.delete_other_windows" or
            "emacs.other_window" or
            "emacs.toggle_preview" or
            "vim.search_forward" or
            "vim.search_backward" or
            "vim.search_next" or
            "vim.search_prev";
    }

    private static Dictionary<string, string>? ParseArgsJson(string? json)
    {
        if (string.IsNullOrWhiteSpace(json))
        {
            return null;
        }
        try
        {
            using var doc = JsonDocument.Parse(json);
            if (doc.RootElement.ValueKind != JsonValueKind.Object)
            {
                return null;
            }
            var dict = new Dictionary<string, string>(StringComparer.Ordinal);
            foreach (var prop in doc.RootElement.EnumerateObject())
            {
                dict[prop.Name] = prop.Value.ValueKind == JsonValueKind.String
                    ? prop.Value.GetString() ?? string.Empty
                    : prop.Value.GetRawText();
            }
            return dict;
        }
        catch (JsonException)
        {
            return null;
        }
    }

    private void RecordNonInsertRepeatable(FfiCommandInvocation invocation)
    {
        if (!_isReplayingRepeat)
        {
            _lastRepeatableEdit = new RepeatableEdit(invocation, 0, 0, null);
        }
    }

    private void BeginInsertRecording(
        FfiCommandInvocation entryInvocation,
        bool isMutatingEntry,
        FfiKeymapMode keymapMode,
        ITypicaTextBuffer target)
    {
        if (keymapMode != FfiKeymapMode.Vim || _isReplayingRepeat)
        {
            return;
        }
        var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, target.BufferText.Length);
        _pendingInsertSession = new InsertRecordingSession(entryInvocation, isMutatingEntry, target.BufferText, loc);
    }

    private void FinishInsertRecording(ITypicaTextBuffer target)
    {
        if (_pendingInsertSession is not { } session)
        {
            return;
        }
        _pendingInsertSession = null;
        if (string.Equals(target.BufferText, session.StartBuffer, StringComparison.Ordinal) && !session.IsMutatingEntry)
        {
            return;
        }
        var endLoc = Math.Clamp(target.SelectedUtf16Range.Start, 0, target.BufferText.Length);
        var inserted = endLoc >= session.StartLocation && endLoc <= target.BufferText.Length
            ? target.BufferText[session.StartLocation..endLoc]
            : string.Empty;
        _lastRepeatableEdit = new RepeatableEdit(session.EntryInvocation, 0, 0, inserted);
    }

    private void ReplayRepeatableEdit(
        RepeatableEdit edit,
        int repeatCount,
        bool hasExplicitCount,
        ITypicaTextBuffer target,
        FfiKeymapMode keymapMode,
        FfiVimMode previousVimMode,
        FfiVimMode vimMode)
    {
        _isReplayingRepeat = true;
        try
        {
            var inv = hasExplicitCount ? edit.Invocation with { Count = (uint)repeatCount } : edit.Invocation;
            if (inv.Operator is { } op)
            {
                var applied = ExecuteOperator(op, inv, Math.Max(1, (int)inv.Count), target, previousVimMode);
                ClearVisualSelection();
                if (!applied)
                {
                    return;
                }
                if (op == FfiVimOperator.Change && !string.IsNullOrEmpty(edit.InsertedText))
                {
                    target.ReplaceUtf16Range(target.SelectedUtf16Range, edit.InsertedText);
                    RetreatCursorAfterLeavingInsert(target);
                }
                _pendingInsertSession = null;
                return;
            }
            Execute(inv, target, keymapMode, previousVimMode, vimMode);
            if (!string.IsNullOrEmpty(edit.InsertedText))
            {
                target.ReplaceUtf16Range(target.SelectedUtf16Range, edit.InsertedText);
                RetreatCursorAfterLeavingInsert(target);
            }
            _pendingInsertSession = null;
        }
        finally
        {
            _isReplayingRepeat = false;
        }
    }

    private void HandleExCommand(string raw, Dictionary<string, string>? args, ITypicaTextBuffer target)
    {
        var cmd = raw.Trim();
        if (cmd.StartsWith(':'))
        {
            cmd = cmd[1..].Trim();
        }
        if (cmd is "w" or "write")
        {
            _onWorkspaceCommand("item.save");
        }
        else if (cmd is "wq" or "x")
        {
            _onWorkspaceCommand("item.save");
        }
        else if (cmd is "q" or "quit")
        {
            _onWorkspaceCommand("nav.close_tab");
        }
        else if (int.TryParse(cmd, out var lineNum) && lineNum > 0)
        {
            var loc = MoveLocation(0, new FfiVimMotion.LineNumber((uint)lineNum), 1, target.BufferText, clampToLineEnd: false);
            target.SelectedUtf16Range = new Utf16Range(loc, 0);
        }
        else if (args is not null && args.TryGetValue("line", out var lineStr) && int.TryParse(lineStr, out var argLine))
        {
            var loc = MoveLocation(0, new FfiVimMotion.LineNumber((uint)Math.Max(1, argLine)), 1, target.BufferText, clampToLineEnd: false);
            target.SelectedUtf16Range = new Utf16Range(loc, 0);
        }
    }

    private void StoreRegister(string? registerName, RegisterValue value, ITypicaTextBuffer target)
    {
        var key = string.IsNullOrEmpty(registerName) ? "\"" : registerName;
        _registers[key] = value;
        _registers["\""] = value;
        target.CopyToClipboard(value.Text);
    }

    private void PutFromRegister(FfiCommandInvocation invocation, bool after, ITypicaTextBuffer target)
    {
        var key = string.IsNullOrEmpty(invocation.Register) ? "\"" : invocation.Register;
        RegisterValue reg;
        if (!_registers.TryGetValue(key, out reg))
        {
            var clip = target.PasteFromClipboard();
            if (string.IsNullOrEmpty(clip))
            {
                return;
            }
            reg = new RegisterValue(clip, Linewise: clip.EndsWith('\n'));
        }

        var text = target.BufferText;
        var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
        if (reg.Linewise)
        {
            var line = FullLineRange(text, loc);
            var insertLoc = after ? line.End : line.Start;
            var payload = reg.Text.EndsWith('\n') ? reg.Text : reg.Text + "\n";
            if (after && insertLoc == text.Length && text.Length > 0 && !text.EndsWith('\n'))
            {
                payload = "\n" + payload.TrimEnd('\n');
            }
            target.ReplaceUtf16Range(new Utf16Range(insertLoc, 0), payload);
            target.SelectedUtf16Range = new Utf16Range(FirstNonBlankLocation(target.BufferText, insertLoc), 0);
        }
        else
        {
            var line = LineContentRange(text, loc);
            var insertLoc = after && loc < line.End ? NextElementEnd(text, loc) : loc;
            target.ReplaceUtf16Range(new Utf16Range(insertLoc, 0), reg.Text);
            target.SelectedUtf16Range = new Utf16Range(Math.Max(insertLoc, insertLoc + reg.Text.Length - 1), 0);
        }
    }

    private static void JoinLines(int count, ITypicaTextBuffer target)
    {
        for (var i = 0; i < count; i++)
        {
            var text = target.BufferText;
            var line = LineContentRange(text, target.SelectedUtf16Range.Start);
            if (line.End >= text.Length)
            {
                break;
            }
            var nextStart = line.End + 1;
            var trimEnd = nextStart;
            while (trimEnd < text.Length && (text[trimEnd] == ' ' || text[trimEnd] == '\t'))
            {
                trimEnd++;
            }
            target.ReplaceUtf16Range(new Utf16Range(line.End, trimEnd - line.End), " ");
            target.SelectedUtf16Range = new Utf16Range(line.End, 0);
        }
    }

    private static void WrapSelection(string prefix, string suffix, ITypicaTextBuffer target)
    {
        var sel = ClampRange(target.SelectedUtf16Range, target.BufferText.Length);
        var selectedText = target.BufferText.Substring(sel.Start, sel.Length);
        target.ReplaceUtf16Range(sel, $"{prefix}{selectedText}{suffix}");
        target.SelectedUtf16Range = new Utf16Range(sel.Start + prefix.Length, selectedText.Length);
    }

    private static void IndentLines(Utf16Range range, bool indent, int count, ITypicaTextBuffer target)
    {
        var text = target.BufferText;
        var safe = ClampRange(range, text.Length);
        var firstLine = FullLineRange(text, safe.Start);
        var lastProbe = safe.Length > 0 ? Math.Max(safe.Start, safe.End - 1) : safe.Start;
        var lastLine = FullLineRange(text, lastProbe);
        var blockRange = new Utf16Range(firstLine.Start, lastLine.End - firstLine.Start);
        var block = text.Substring(blockRange.Start, blockRange.Length);
        var pad = new string(' ', 2 * count);
        var lines = block.Split('\n');
        for (var i = 0; i < lines.Length; i++)
        {
            if (i == lines.Length - 1 && lines[i].Length == 0 && block.EndsWith('\n'))
            {
                continue;
            }
            if (indent)
            {
                lines[i] = pad + lines[i];
            }
            else
            {
                var remove = 0;
                while (remove < 2 * count && remove < lines[i].Length && lines[i][remove] == ' ')
                {
                    remove++;
                }
                lines[i] = lines[i][remove..];
            }
        }
        target.ReplaceUtf16Range(blockRange, string.Join('\n', lines));
    }

    private static void RetreatCursorAfterLeavingInsert(ITypicaTextBuffer target)
    {
        var text = target.BufferText;
        var loc = Math.Clamp(target.SelectedUtf16Range.Start, 0, text.Length);
        var line = LineContentRange(text, loc);
        if (loc > line.Start)
        {
            loc = RetreatComposedChars(text, loc, 1, line.Start);
        }
        target.SelectedUtf16Range = new Utf16Range(loc, 0);
    }

    private static (FfiVimOperator Op, FfiCommandInvocation Invocation)? ResolveOperatorInvocation(
        FfiCommandInvocation invocation,
        FfiVimMode previousVimMode)
    {
        if (invocation.Operator is { } op)
        {
            return (op, invocation);
        }
        if (DirectLineOperators.TryGetValue(invocation.CommandId, out var lineEntry))
        {
            var resolved = invocation with
            {
                Operator = lineEntry.Op,
                Target = invocation.Target ?? lineEntry.Target
            };
            return (lineEntry.Op, resolved);
        }
        if (DirectMotionOperators.TryGetValue(invocation.CommandId, out var motionOp))
        {
            var resolved = invocation with
            {
                Operator = motionOp,
                Target = invocation.Target ?? (previousVimMode == FfiVimMode.VisualLine ? new FfiCommandTarget.Line() : null)
            };
            return (motionOp, resolved);
        }
        return null;
    }

    private static FfiVimMotion? ResolveMotion(
        FfiCommandInvocation invocation,
        Dictionary<string, string>? parsedArgs)
    {
        if (invocation.Target is FfiCommandTarget.Motion m)
        {
            return m.Value;
        }
        return invocation.CommandId switch
        {
            "vim.move_left" or "editor.move_left" or "emacs.move_backward_char" => new FfiVimMotion.Left(),
            "vim.move_right" or "editor.move_right" or "emacs.move_forward_char" => new FfiVimMotion.Right(),
            "vim.move_up" or "editor.move_up" or "emacs.move_prev_line" => new FfiVimMotion.Up(),
            "vim.move_down" or "editor.move_down" or "emacs.move_next_line" => new FfiVimMotion.Down(),
            "vim.move_word_forward" or "editor.move_word_forward" or "emacs.move_forward_word" => new FfiVimMotion.WordForward(),
            "vim.move_word_backward" or "editor.move_word_backward" or "emacs.move_backward_word" => new FfiVimMotion.WordBackward(),
            "vim.move_word_end" => new FfiVimMotion.WordEnd(),
            "vim.move_big_word_forward" => new FfiVimMotion.BigWordForward(),
            "vim.move_big_word_backward" => new FfiVimMotion.BigWordBackward(),
            "vim.move_big_word_end" => new FfiVimMotion.BigWordEnd(),
            "vim.move_line_start" or "editor.move_line_start" or "emacs.move_line_start" => new FfiVimMotion.LineStart(),
            "vim.move_first_non_blank" => new FfiVimMotion.FirstNonBlank(),
            "vim.move_line_end" or "editor.move_line_end" or "emacs.move_line_end" => new FfiVimMotion.LineEnd(),
            "vim.move_doc_start" or "editor.move_doc_start" or "emacs.move_doc_start" => new FfiVimMotion.DocStart(),
            "vim.move_doc_end" or "editor.move_doc_end" or "emacs.move_doc_end" => new FfiVimMotion.DocEnd(),
            "vim.move_line_number" => ResolveLineNumberMotion(invocation, parsedArgs),
            "vim.move_paragraph_forward" => new FfiVimMotion.ParagraphForward(),
            "vim.move_paragraph_backward" => new FfiVimMotion.ParagraphBackward(),
            "vim.move_matching_bracket" => new FfiVimMotion.MatchingBracket(),
            "vim.find_char_forward" => new FfiVimMotion.FindCharForward(invocation.CharArg ?? string.Empty),
            "vim.find_char_backward" => new FfiVimMotion.FindCharBackward(invocation.CharArg ?? string.Empty),
            "vim.till_char_forward" => new FfiVimMotion.TillCharForward(invocation.CharArg ?? string.Empty),
            "vim.till_char_backward" => new FfiVimMotion.TillCharBackward(invocation.CharArg ?? string.Empty),
            "vim.repeat_find" => new FfiVimMotion.RepeatFind(),
            "vim.repeat_find_reverse" => new FfiVimMotion.RepeatFindReverse(),
            _ => null
        };
    }

    private static FfiVimMotion ResolveLineNumberMotion(
        FfiCommandInvocation invocation,
        Dictionary<string, string>? parsedArgs)
    {
        if (parsedArgs is not null &&
            parsedArgs.TryGetValue("line", out var lineStr) &&
            int.TryParse(lineStr, NumberStyles.Integer, CultureInfo.InvariantCulture, out var lineNum))
        {
            return new FfiVimMotion.LineNumber((uint)Math.Max(1, lineNum));
        }
        if (invocation.Count > 1)
        {
            return new FfiVimMotion.LineNumber(invocation.Count);
        }
        return new FfiVimMotion.DocEnd();
    }

    private (Utf16Range Range, bool Linewise) ResolveOperatorMotionRange(
        FfiVimMotion motion,
        FfiVimOperator op,
        int count,
        string text,
        int start)
    {
        if (motion is FfiVimMotion.Down or FfiVimMotion.Up or FfiVimMotion.ParagraphForward or FfiVimMotion.ParagraphBackward or FfiVimMotion.DocStart or FfiVimMotion.DocEnd or FfiVimMotion.LineNumber)
        {
            var dest = MoveLocation(start, motion, count, text, clampToLineEnd: false);
            return (LinewiseVisualRange(start, dest, text), true);
        }

        if (op == FfiVimOperator.Change && motion is FfiVimMotion.WordForward or FfiVimMotion.BigWordForward)
        {
            var dest = MoveWordForwardEndForChange(text, start, count, motion is FfiVimMotion.BigWordForward);
            return (new Utf16Range(start, Math.Max(0, dest - start)), false);
        }

        if (motion is FfiVimMotion.WordForward or FfiVimMotion.BigWordForward)
        {
            var mid = count > 1
                ? MoveLocation(start, motion, count - 1, text, clampToLineEnd: false)
                : start;
            var midLineEnd = LineContentRange(text, mid).End;
            var dest = MoveLocation(mid, motion, 1, text, clampToLineEnd: false);
            if (mid < midLineEnd && dest > midLineEnd)
            {
                dest = midLineEnd;
            }
            return (new Utf16Range(start, Math.Max(0, dest - start)), false);
        }

        var moved = MoveLocation(start, motion, count, text, clampToLineEnd: false);
        var inclusive = motion is FfiVimMotion.WordEnd or FfiVimMotion.BigWordEnd or FfiVimMotion.FindCharForward or FfiVimMotion.TillCharForward or FfiVimMotion.MatchingBracket;
        var lo = Math.Min(start, moved);
        var hi = Math.Max(start, moved);
        if (inclusive && hi < text.Length && text[hi] != '\n')
        {
            hi = NextElementEnd(text, hi);
        }
        return (new Utf16Range(lo, Math.Max(0, hi - lo)), false);
    }

    private static int MoveWordForwardEndForChange(string text, int start, int count, bool bigWord)
    {
        var pos = start;
        for (var i = 0; i < count && pos < text.Length; i++)
        {
            var cls = ClassifyChar(text[pos], bigWord);
            while (pos < text.Length && text[pos] != '\n' && ClassifyChar(text[pos], bigWord) == cls)
            {
                pos++;
            }
            if (i + 1 < count)
            {
                while (pos < text.Length && text[pos] != '\n' && char.IsWhiteSpace(text[pos]))
                {
                    pos++;
                }
            }
        }
        return pos;
    }

    private int MoveLocation(int from, FfiVimMotion motion, int count, string text, bool clampToLineEnd)
    {
        var loc = Math.Clamp(from, 0, text.Length);
        switch (motion)
        {
            case FfiVimMotion.Left:
                return RetreatComposedChars(text, loc, count, LineContentRange(text, loc).Start);

            case FfiVimMotion.Right:
            {
                var line = LineContentRange(text, loc);
                var limit = clampToLineEnd && line.Length > 0 ? RetreatComposedChars(text, line.End, 1, line.Start) : line.End;
                return AdvanceComposedChars(text, loc, count, limit);
            }

            case FfiVimMotion.Up:
                return MoveVertical(text, loc, -count, clampToLineEnd);

            case FfiVimMotion.Down:
                return MoveVertical(text, loc, count, clampToLineEnd);

            case FfiVimMotion.LineStart:
                return LineContentRange(text, loc).Start;

            case FfiVimMotion.FirstNonBlank:
                return FirstNonBlankLocation(text, loc);

            case FfiVimMotion.LineEnd:
            {
                var line = LineContentRange(text, loc);
                return clampToLineEnd && line.Length > 0
                    ? RetreatComposedChars(text, line.End, 1, line.Start)
                    : line.End;
            }

            case FfiVimMotion.DocStart:
                return 0;

            case FfiVimMotion.DocEnd:
                return text.Length == 0 ? 0 : LineContentRange(text, text.Length).Start;

            case FfiVimMotion.LineNumber ln:
            {
                var targetLine = Math.Max(1, (int)ln.Line);
                var currentLine = 1;
                var pos = 0;
                while (pos < text.Length && currentLine < targetLine)
                {
                    if (text[pos] == '\n')
                    {
                        currentLine++;
                    }
                    pos++;
                }
                return FirstNonBlankLocation(text, pos);
            }

            case FfiVimMotion.WordForward:
                return MoveWordForward(text, loc, count, bigWord: false);

            case FfiVimMotion.BigWordForward:
                return MoveWordForward(text, loc, count, bigWord: true);

            case FfiVimMotion.WordBackward:
                return MoveWordBackward(text, loc, count, bigWord: false);

            case FfiVimMotion.BigWordBackward:
                return MoveWordBackward(text, loc, count, bigWord: true);

            case FfiVimMotion.WordEnd:
                return MoveWordEnd(text, loc, count, bigWord: false);

            case FfiVimMotion.BigWordEnd:
                return MoveWordEnd(text, loc, count, bigWord: true);

            case FfiVimMotion.ParagraphForward:
                return MoveParagraph(text, loc, count, forward: true);

            case FfiVimMotion.ParagraphBackward:
                return MoveParagraph(text, loc, count, forward: false);

            case FfiVimMotion.MatchingBracket:
                return FindMatchingBracket(text, loc);

            case FfiVimMotion.FindCharForward f:
                return FindCharInLine(text, loc, f.Ch, count, forward: true, till: false);

            case FfiVimMotion.FindCharBackward b:
                return FindCharInLine(text, loc, b.Ch, count, forward: false, till: false);

            case FfiVimMotion.TillCharForward tf:
                return FindCharInLine(text, loc, tf.Ch, count, forward: true, till: true);

            case FfiVimMotion.TillCharBackward tb:
                return FindCharInLine(text, loc, tb.Ch, count, forward: false, till: true);

            case FfiVimMotion.RepeatFind:
                return _lastFindChar is { } rf
                    ? FindCharInLine(text, loc, rf.Ch, count, rf.Forward, rf.Till)
                    : loc;

            case FfiVimMotion.RepeatFindReverse:
                return _lastFindChar is { } rfr
                    ? FindCharInLine(text, loc, rfr.Ch, count, !rfr.Forward, rfr.Till)
                    : loc;

            default:
                return loc;
        }
    }

    private static Utf16Range? ResolveTextObjectRange(FfiVimTextObject obj, string text, int loc, int count)
    {
        var pos = Math.Clamp(loc, 0, text.Length);
        var inner = obj.Scope == FfiTextObjectScope.Inner;

        switch (obj.Kind)
        {
            case FfiTextObjectKind.Word:
            case FfiTextObjectKind.BigWord:
            {
                if (pos >= text.Length)
                {
                    return null;
                }
                var big = obj.Kind == FfiTextObjectKind.BigWord;
                var cls = ClassifyChar(text[pos], big);
                var start = pos;
                while (start > 0 && text[start - 1] != '\n' && ClassifyChar(text[start - 1], big) == cls)
                {
                    start--;
                }
                var end = pos;
                while (end < text.Length && text[end] != '\n' && ClassifyChar(text[end], big) == cls)
                {
                    end++;
                }
                if (!inner)
                {
                    while (end < text.Length && text[end] is ' ' or '\t')
                    {
                        end++;
                    }
                }
                return new Utf16Range(start, end - start);
            }

            case FfiTextObjectKind.Parens:
                return FindDelimitedObject(text, pos, '(', ')', inner);
            case FfiTextObjectKind.Brackets:
                return FindDelimitedObject(text, pos, '[', ']', inner);
            case FfiTextObjectKind.Braces:
                return FindDelimitedObject(text, pos, '{', '}', inner);
            case FfiTextObjectKind.AngleBrackets:
                return FindDelimitedObject(text, pos, '<', '>', inner);
            case FfiTextObjectKind.SingleQuote:
                return FindQuoteObject(text, pos, '\'', inner);
            case FfiTextObjectKind.DoubleQuote:
                return FindQuoteObject(text, pos, '"', inner);
            case FfiTextObjectKind.Backtick:
                return FindQuoteObject(text, pos, '`', inner);
            case FfiTextObjectKind.Paragraph:
            {
                var start = MoveParagraph(text, pos, 1, forward: false);
                var end = MoveParagraph(text, pos, count, forward: true);
                return new Utf16Range(start, Math.Max(0, end - start));
            }
            default:
                return null;
        }
    }

    private static Utf16Range? FindDelimitedObject(string text, int pos, char open, char close, bool inner)
    {
        var depth = 0;
        var openIdx = -1;
        for (var i = pos; i >= 0; i--)
        {
            if (i < pos && text[i] == close)
            {
                depth++;
            }
            else if (text[i] == open)
            {
                if (depth == 0)
                {
                    openIdx = i;
                    break;
                }
                depth--;
            }
        }
        if (openIdx < 0)
        {
            var line = LineContentRange(text, pos);
            openIdx = text.IndexOf(open, pos, line.End - pos);
            if (openIdx < 0)
            {
                return null;
            }
        }

        depth = 1;
        var closeIdx = -1;
        for (var i = openIdx + 1; i < text.Length; i++)
        {
            if (text[i] == open)
            {
                depth++;
            }
            else if (text[i] == close)
            {
                depth--;
                if (depth == 0)
                {
                    closeIdx = i;
                    break;
                }
            }
        }
        if (closeIdx < 0)
        {
            return null;
        }
        return inner
            ? new Utf16Range(openIdx + 1, Math.Max(0, closeIdx - openIdx - 1))
            : new Utf16Range(openIdx, closeIdx - openIdx + 1);
    }

    private static Utf16Range? FindQuoteObject(string text, int pos, char quote, bool inner)
    {
        var line = LineContentRange(text, pos);
        var left = -1;
        for (var i = pos; i >= line.Start; i--)
        {
            if (text[i] == quote)
            {
                left = i;
                break;
            }
        }
        if (left < 0)
        {
            left = text.IndexOf(quote, pos, line.End - pos);
            if (left < 0)
            {
                return null;
            }
        }
        var right = text.IndexOf(quote, left + 1, line.End - (left + 1));
        if (right < 0)
        {
            return null;
        }
        return inner
            ? new Utf16Range(left + 1, Math.Max(0, right - left - 1))
            : new Utf16Range(left, right - left + 1);
    }

    private Utf16Range? EmacsActiveRegion(ITypicaTextBuffer target)
    {
        if (!_isMarkActive || _markRing.Count == 0)
        {
            return null;
        }
        var mark = Math.Clamp(_markRing[^1], 0, target.BufferText.Length);
        var point = Math.Clamp(target.SelectedUtf16Range.Start, 0, target.BufferText.Length);
        var lo = Math.Min(mark, point);
        var hi = Math.Max(mark, point);
        return new Utf16Range(lo, hi - lo);
    }

    private static int MoveVertical(string text, int loc, int deltaLines, bool clampToLineEnd)
    {
        var currentLine = LineContentRange(text, loc);
        var column = loc - currentLine.Start;
        var pos = loc;

        if (deltaLines > 0)
        {
            for (var i = 0; i < deltaLines; i++)
            {
                var line = LineContentRange(text, pos);
                if (line.End >= text.Length)
                {
                    break;
                }
                pos = line.End + 1;
            }
        }
        else if (deltaLines < 0)
        {
            for (var i = 0; i < -deltaLines; i++)
            {
                var line = LineContentRange(text, pos);
                if (line.Start == 0)
                {
                    break;
                }
                pos = line.Start - 1;
            }
        }

        var targetLine = LineContentRange(text, pos);
        var targetLoc = Math.Min(targetLine.Start + column, targetLine.End);
        if (clampToLineEnd && targetLine.Length > 0 && targetLoc == targetLine.End)
        {
            targetLoc = RetreatComposedChars(text, targetLine.End, 1, targetLine.Start);
        }
        return targetLoc;
    }

    private static int MoveWordForward(string text, int loc, int count, bool bigWord)
    {
        var pos = loc;
        for (var i = 0; i < count && pos < text.Length; i++)
        {
            var cls = ClassifyChar(text[pos], bigWord);
            while (pos < text.Length && ClassifyChar(text[pos], bigWord) == cls && !char.IsWhiteSpace(text[pos]))
            {
                pos++;
            }
            while (pos < text.Length && char.IsWhiteSpace(text[pos]))
            {
                pos++;
            }
        }
        return pos;
    }

    private static int MoveWordBackward(string text, int loc, int count, bool bigWord)
    {
        var pos = loc;
        for (var i = 0; i < count && pos > 0; i++)
        {
            pos--;
            while (pos > 0 && char.IsWhiteSpace(text[pos]))
            {
                pos--;
            }
            var cls = ClassifyChar(text[pos], bigWord);
            while (pos > 0 && !char.IsWhiteSpace(text[pos - 1]) && ClassifyChar(text[pos - 1], bigWord) == cls)
            {
                pos--;
            }
        }
        return pos;
    }

    private static int MoveWordEnd(string text, int loc, int count, bool bigWord)
    {
        var pos = loc;
        for (var i = 0; i < count && pos < text.Length; i++)
        {
            if (pos + 1 < text.Length)
            {
                pos++;
            }
            while (pos < text.Length && char.IsWhiteSpace(text[pos]))
            {
                pos++;
            }
            if (pos >= text.Length)
            {
                return text.Length;
            }
            var cls = ClassifyChar(text[pos], bigWord);
            while (pos + 1 < text.Length && !char.IsWhiteSpace(text[pos + 1]) && ClassifyChar(text[pos + 1], bigWord) == cls)
            {
                pos++;
            }
        }
        return pos;
    }

    private static int MoveParagraph(string text, int loc, int count, bool forward)
    {
        var pos = loc;
        for (var i = 0; i < count; i++)
        {
            if (forward)
            {
                while (pos < text.Length && LineContentRange(text, pos).Length == 0)
                {
                    var line = LineContentRange(text, pos);
                    pos = Math.Min(text.Length, line.End + 1);
                }
                while (pos < text.Length && LineContentRange(text, pos).Length > 0)
                {
                    var line = LineContentRange(text, pos);
                    pos = Math.Min(text.Length, line.End + 1);
                }
            }
            else
            {
                while (pos > 0 && LineContentRange(text, pos).Length == 0)
                {
                    var line = LineContentRange(text, pos);
                    pos = Math.Max(0, line.Start - 1);
                }
                while (pos > 0 && LineContentRange(text, pos).Length > 0)
                {
                    var line = LineContentRange(text, pos);
                    if (line.Start == 0)
                    {
                        pos = 0;
                        break;
                    }
                    pos = line.Start - 1;
                }
            }
        }
        return pos;
    }

    private static int FindMatchingBracket(string text, int loc)
    {
        if (loc >= text.Length)
        {
            return loc;
        }
        var ch = text[loc];
        var (match, forward) = ch switch
        {
            '(' => (')', true),
            '[' => (']', true),
            '{' => ('}', true),
            '<' => ('>', true),
            ')' => ('(', false),
            ']' => ('[', false),
            '}' => ('{', false),
            '>' => ('<', false),
            _ => ('\0', true)
        };
        if (match == '\0')
        {
            return loc;
        }
        var depth = 1;
        var step = forward ? 1 : -1;
        for (var i = loc + step; i >= 0 && i < text.Length; i += step)
        {
            if (text[i] == ch)
            {
                depth++;
            }
            else if (text[i] == match)
            {
                depth--;
                if (depth == 0)
                {
                    return i;
                }
            }
        }
        return loc;
    }

    private static int FindCharInLine(string text, int loc, string chStr, int count, bool forward, bool till)
    {
        if (string.IsNullOrEmpty(chStr))
        {
            return loc;
        }
        var target = chStr[0];
        var line = LineContentRange(text, loc);
        var hits = 0;
        if (forward)
        {
            for (var i = loc + 1; i < line.End; i++)
            {
                if (text[i] == target)
                {
                    hits++;
                    if (hits == count)
                    {
                        return till ? Math.Max(loc, i - 1) : i;
                    }
                }
            }
        }
        else
        {
            for (var i = loc - 1; i >= line.Start; i--)
            {
                if (text[i] == target)
                {
                    hits++;
                    if (hits == count)
                    {
                        return till ? Math.Min(loc, i + 1) : i;
                    }
                }
            }
        }
        return loc;
    }

    private static int ClassifyChar(char c, bool bigWord)
    {
        if (char.IsWhiteSpace(c))
        {
            return 0;
        }
        if (bigWord)
        {
            return 1;
        }
        return (char.IsLetterOrDigit(c) || c == '_') ? 1 : 2;
    }

    private static Utf16Range LineContentRange(string text, int loc)
    {
        var safe = Math.Clamp(loc, 0, text.Length);
        var start = safe > 0 ? text.LastIndexOf('\n', safe - 1) + 1 : 0;
        var end = text.IndexOf('\n', safe);
        if (end < 0)
        {
            end = text.Length;
        }
        return new Utf16Range(start, end - start);
    }

    private static Utf16Range FullLineRange(string text, int loc)
    {
        var content = LineContentRange(text, loc);
        var end = content.End < text.Length && text[content.End] == '\n' ? content.End + 1 : content.End;
        return new Utf16Range(content.Start, end - content.Start);
    }

    private static Utf16Range LineSpanRange(string text, int loc, int count)
    {
        var first = FullLineRange(text, loc);
        var end = first.End;
        for (var i = 1; i < count && end < text.Length; i++)
        {
            end = FullLineRange(text, end).End;
        }
        return new Utf16Range(first.Start, end - first.Start);
    }

    private static int FirstNonBlankLocation(string text, int loc)
    {
        var line = LineContentRange(text, loc);
        var pos = line.Start;
        while (pos < line.End && (text[pos] == ' ' || text[pos] == '\t'))
        {
            pos++;
        }
        return pos;
    }

    private static Utf16Range InclusiveVisualRange(int anchor, int head, string text)
    {
        var lo = Math.Clamp(Math.Min(anchor, head), 0, text.Length);
        var hi = Math.Clamp(Math.Max(anchor, head), 0, text.Length);
        var hiEnd = hi < text.Length ? NextElementEnd(text, hi) : hi;
        return new Utf16Range(lo, hiEnd - lo);
    }

    private static Utf16Range LinewiseVisualRange(int anchor, int head, string text)
    {
        var lo = Math.Clamp(Math.Min(anchor, head), 0, text.Length);
        var hi = Math.Clamp(Math.Max(anchor, head), 0, text.Length);
        var start = FullLineRange(text, lo).Start;
        var end = FullLineRange(text, hi).End;
        return new Utf16Range(start, end - start);
    }

    private bool IsLastYankValid(ITypicaTextBuffer target, out YankSequenceState state)
    {
        if (_lastYankState is not { } current)
        {
            state = default;
            return false;
        }

        var buffer = target.BufferText;
        var sel = target.SelectedUtf16Range;
        if (current.Range.Start < 0 ||
            current.Range.End > buffer.Length ||
            sel.Length != 0 ||
            sel.Start != current.ExpectedCursor ||
            !string.Equals(buffer.Substring(current.Range.Start, current.Range.Length), current.Text, StringComparison.Ordinal))
        {
            state = default;
            return false;
        }

        state = current;
        return true;
    }

    private static Utf16Range ClampRange(Utf16Range range, int length)
    {
        var start = Math.Clamp(range.Start, 0, length);
        var len = Math.Clamp(range.Length, 0, length - start);
        return new Utf16Range(start, len);
    }

    private static int NextElementEnd(string text, int index)
    {
        if (index >= text.Length)
        {
            return text.Length;
        }
        var len = StringInfo.GetNextTextElementLength(text, index);
        return Math.Min(text.Length, index + Math.Max(1, len));
    }

    private static int AdvanceComposedChars(string text, int from, int steps, int limit)
    {
        var pos = Math.Min(from, limit);
        for (var i = 0; i < steps && pos < limit; i++)
        {
            pos = Math.Min(limit, NextElementEnd(text, pos));
        }
        return pos;
    }

    private static int RetreatComposedChars(string text, int from, int steps, int limit)
    {
        var pos = Math.Max(from, limit);
        for (var i = 0; i < steps && pos > limit; i++)
        {
            pos--;
            if (pos > limit && char.IsLowSurrogate(text[pos]) && char.IsHighSurrogate(text[pos - 1]))
            {
                pos--;
            }
        }
        return pos;
    }
}

using System.ComponentModel;
using System.Runtime.CompilerServices;
using System.Text;
using Typica.Core.Editor;
using Typica.Core.Ffi;

namespace Typica.Core;

public enum WorkspaceBreakpoint
{
    Narrow,
    Medium,
    Wide
}

public enum EditorPresentationMode
{
    LivePreview,
    Source,
    Split
}

public sealed class EditorFindReplaceState : INotifyPropertyChanged
{
    private readonly WorkspaceLayoutState _layout;
    private bool _isVisible;
    private bool _isReplaceVisible;
    private string _findText = string.Empty;
    private string _replaceText = string.Empty;
    private bool _isCaseSensitive;
    private IReadOnlyList<Utf16Range> _matchRanges = Array.Empty<Utf16Range>();
    private int? _activeMatchIndex;
    private Utf16Range? _activeMatchRange;
    private int _revealToken;
    private bool _suppressRefresh;

    internal EditorFindReplaceState(WorkspaceLayoutState layout)
    {
        _layout = layout ?? throw new ArgumentNullException(nameof(layout));
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public bool IsVisible
    {
        get => _isVisible;
        private set => SetField(ref _isVisible, value);
    }

    public bool IsReplaceVisible
    {
        get => _isReplaceVisible;
        set => SetField(ref _isReplaceVisible, value);
    }

    public string FindText
    {
        get => _findText;
        set
        {
            var next = value ?? string.Empty;
            if (SetField(ref _findText, next))
            {
                OnPropertyChanged(nameof(MatchBadgeText));
                if (!_suppressRefresh)
                {
                    RefreshMatches(syncSelection: true);
                }
            }
        }
    }

    public string ReplaceText
    {
        get => _replaceText;
        set => SetField(ref _replaceText, value ?? string.Empty);
    }

    public bool IsCaseSensitive
    {
        get => _isCaseSensitive;
        set
        {
            if (SetField(ref _isCaseSensitive, value) && !_suppressRefresh)
            {
                RefreshMatches(syncSelection: true);
            }
        }
    }

    public IReadOnlyList<Utf16Range> MatchRanges
    {
        get => _matchRanges;
        private set
        {
            if (SetField(ref _matchRanges, value))
            {
                OnPropertyChanged(nameof(MatchCount));
                OnPropertyChanged(nameof(MatchBadgeText));
            }
        }
    }

    public int MatchCount => _matchRanges.Count;

    public int? ActiveMatchIndex
    {
        get => _activeMatchIndex;
        private set
        {
            if (SetField(ref _activeMatchIndex, value))
            {
                OnPropertyChanged(nameof(MatchBadgeText));
            }
        }
    }

    public Utf16Range? ActiveMatchRange
    {
        get => _activeMatchRange;
        private set => SetField(ref _activeMatchRange, value);
    }

    public int RevealToken
    {
        get => _revealToken;
        private set => SetField(ref _revealToken, value);
    }

    public string MatchBadgeText
    {
        get
        {
            if (string.IsNullOrEmpty(_findText))
            {
                return "0";
            }
            if (_activeMatchIndex is { } idx)
            {
                return $"{idx + 1}/{_matchRanges.Count}";
            }
            return $"0/{_matchRanges.Count}";
        }
    }

    public bool Open(bool includeReplace = false)
    {
        if (!_layout.CanUseInEditorFind)
        {
            return false;
        }
        IsVisible = true;
        if (includeReplace)
        {
            IsReplaceVisible = true;
        }
        var revealBefore = _revealToken;
        RefreshMatches(syncSelection: !string.IsNullOrEmpty(_findText));
        if (_revealToken == revealBefore)
        {
            RevealToken = unchecked(_revealToken + 1);
        }
        return true;
    }

    public void Close()
    {
        IsVisible = false;
        IsReplaceVisible = false;
    }

    public void SetFindText(string? query)
    {
        FindText = query ?? string.Empty;
    }

    public void SetReplaceText(string? replacement)
    {
        ReplaceText = replacement ?? string.Empty;
    }

    public void SetCaseSensitive(bool caseSensitive)
    {
        IsCaseSensitive = caseSensitive;
    }

    public void RefreshMatches(bool syncSelection = false)
    {
        if (!_layout.CanUseInEditorFind || string.IsNullOrEmpty(_findText))
        {
            MatchRanges = Array.Empty<Utf16Range>();
            ActiveMatchIndex = null;
            ActiveMatchRange = null;
            return;
        }

        var content = _layout.CurrentDraftContent;
        var matches = ComputeMatches(content, _findText, _isCaseSensitive);
        MatchRanges = matches;
        if (matches.Count == 0)
        {
            ActiveMatchIndex = null;
            ActiveMatchRange = null;
            return;
        }

        var preferred = new Utf16Range(_layout.EditorSelectionStart, _layout.EditorSelectionLength);
        var chosenIndex = ResolveActiveMatchIndex(matches, preferred);
        var chosenRange = matches[chosenIndex];
        ActiveMatchIndex = chosenIndex;
        ActiveMatchRange = chosenRange;
        if (syncSelection)
        {
            _layout.SetEditorSelection(chosenRange.Start, chosenRange.Length);
            RevealToken = unchecked(_revealToken + 1);
        }
    }

    public bool FindNext()
    {
        if (!_layout.CanUseInEditorFind || string.IsNullOrEmpty(_findText))
        {
            RefreshMatches(syncSelection: false);
            return false;
        }

        var matches = ComputeMatches(_layout.CurrentDraftContent, _findText, _isCaseSensitive);
        MatchRanges = matches;
        if (matches.Count == 0)
        {
            ActiveMatchIndex = null;
            ActiveMatchRange = null;
            return false;
        }

        var currentSel = new Utf16Range(_layout.EditorSelectionStart, _layout.EditorSelectionLength);
        int nextIndex;
        if (_activeMatchIndex is { } activeIdx
            && activeIdx >= 0
            && activeIdx < matches.Count
            && matches[activeIdx] == currentSel)
        {
            nextIndex = (activeIdx + 1) % matches.Count;
        }
        else
        {
            nextIndex = 0;
            for (var i = 0; i < matches.Count; i++)
            {
                if (matches[i].Start >= _layout.EditorSelectionStart)
                {
                    nextIndex = i;
                    break;
                }
            }
        }

        var range = matches[nextIndex];
        ActiveMatchIndex = nextIndex;
        ActiveMatchRange = range;
        _layout.SetEditorSelection(range.Start, range.Length);
        RevealToken = unchecked(_revealToken + 1);
        return true;
    }

    public bool FindPrevious()
    {
        if (!_layout.CanUseInEditorFind || string.IsNullOrEmpty(_findText))
        {
            RefreshMatches(syncSelection: false);
            return false;
        }

        var matches = ComputeMatches(_layout.CurrentDraftContent, _findText, _isCaseSensitive);
        MatchRanges = matches;
        if (matches.Count == 0)
        {
            ActiveMatchIndex = null;
            ActiveMatchRange = null;
            return false;
        }

        var currentSel = new Utf16Range(_layout.EditorSelectionStart, _layout.EditorSelectionLength);
        int prevIndex;
        if (_activeMatchIndex is { } activeIdx
            && activeIdx >= 0
            && activeIdx < matches.Count
            && matches[activeIdx] == currentSel)
        {
            prevIndex = (activeIdx - 1 + matches.Count) % matches.Count;
        }
        else
        {
            prevIndex = matches.Count - 1;
            for (var i = matches.Count - 1; i >= 0; i--)
            {
                if (matches[i].Start < _layout.EditorSelectionStart)
                {
                    prevIndex = i;
                    break;
                }
            }
        }

        var range = matches[prevIndex];
        ActiveMatchIndex = prevIndex;
        ActiveMatchRange = range;
        _layout.SetEditorSelection(range.Start, range.Length);
        RevealToken = unchecked(_revealToken + 1);
        return true;
    }

    public bool ReplaceCurrent()
    {
        if (!_layout.CanUseInEditorFind || string.IsNullOrEmpty(_findText))
        {
            RefreshMatches(syncSelection: false);
            return false;
        }

        var currentContent = _layout.CurrentDraftContent;
        var matches = ComputeMatches(currentContent, _findText, _isCaseSensitive);
        MatchRanges = matches;
        if (matches.Count == 0)
        {
            ActiveMatchIndex = null;
            ActiveMatchRange = null;
            return false;
        }

        var currentSel = new Utf16Range(_layout.EditorSelectionStart, _layout.EditorSelectionLength);
        int targetIndex;
        if (_activeMatchIndex is { } activeIdx
            && activeIdx >= 0
            && activeIdx < matches.Count
            && matches[activeIdx] == currentSel)
        {
            targetIndex = activeIdx;
        }
        else
        {
            targetIndex = ResolveActiveMatchIndex(matches, currentSel);
        }

        var targetRange = matches[targetIndex];
        var updated = string.Concat(
            currentContent.AsSpan(0, targetRange.Start),
            _replaceText,
            currentContent.AsSpan(targetRange.End));
        var postCursor = targetRange.Start + _replaceText.Length;

        var nextMatches = ComputeMatches(updated, _findText, _isCaseSensitive);
        int? nextActiveIndex;
        Utf16Range? nextActiveRange;
        int nextSelectionStart;
        int nextSelectionLength;
        if (nextMatches.Count == 0)
        {
            nextActiveIndex = null;
            nextActiveRange = null;
            nextSelectionStart = Math.Min(postCursor, updated.Length);
            nextSelectionLength = 0;
        }
        else
        {
            var nextIdx = 0;
            for (var i = 0; i < nextMatches.Count; i++)
            {
                if (nextMatches[i].Start >= postCursor)
                {
                    nextIdx = i;
                    break;
                }
            }
            var nextRange = nextMatches[nextIdx];
            nextActiveIndex = nextIdx;
            nextActiveRange = nextRange;
            nextSelectionStart = nextRange.Start;
            nextSelectionLength = nextRange.Length;
        }

        if (!string.Equals(updated, currentContent, StringComparison.Ordinal))
        {
            _layout.CommitFindReplaceDraftContent(updated);
        }

        MatchRanges = nextMatches;
        ActiveMatchIndex = nextActiveIndex;
        ActiveMatchRange = nextActiveRange;
        _layout.SetEditorSelection(nextSelectionStart, nextSelectionLength);
        RevealToken = unchecked(_revealToken + 1);
        return true;
    }

    public int ReplaceAll()
    {
        if (!_layout.CanUseInEditorFind || string.IsNullOrEmpty(_findText))
        {
            RefreshMatches(syncSelection: false);
            return 0;
        }

        var currentContent = _layout.CurrentDraftContent;
        var matches = ComputeMatches(currentContent, _findText, _isCaseSensitive);
        MatchRanges = matches;
        if (matches.Count == 0)
        {
            ActiveMatchIndex = null;
            ActiveMatchRange = null;
            return 0;
        }

        var sb = new StringBuilder(currentContent.Length);
        var cursor = 0;
        foreach (var range in matches)
        {
            if (range.Start > cursor)
            {
                sb.Append(currentContent, cursor, range.Start - cursor);
            }
            sb.Append(_replaceText);
            cursor = range.End;
        }
        if (cursor < currentContent.Length)
        {
            sb.Append(currentContent, cursor, currentContent.Length - cursor);
        }

        var updated = sb.ToString();
        var remaining = ComputeMatches(updated, _findText, _isCaseSensitive);
        int? nextActiveIndex;
        Utf16Range? nextActiveRange;
        int nextSelectionStart;
        int nextSelectionLength;
        if (remaining.Count == 0)
        {
            nextActiveIndex = null;
            nextActiveRange = null;
            nextSelectionStart = Math.Min(_layout.EditorSelectionStart, updated.Length);
            nextSelectionLength = 0;
        }
        else
        {
            nextActiveIndex = 0;
            nextActiveRange = remaining[0];
            nextSelectionStart = remaining[0].Start;
            nextSelectionLength = remaining[0].Length;
        }

        if (!string.Equals(updated, currentContent, StringComparison.Ordinal))
        {
            _layout.CommitFindReplaceDraftContent(updated);
        }

        MatchRanges = remaining;
        ActiveMatchIndex = nextActiveIndex;
        ActiveMatchRange = nextActiveRange;
        _layout.SetEditorSelection(nextSelectionStart, nextSelectionLength);
        RevealToken = unchecked(_revealToken + 1);
        return matches.Count;
    }

    public void Clear(bool closeBar, bool clearQueries)
    {
        if (closeBar)
        {
            IsVisible = false;
            IsReplaceVisible = false;
        }
        if (clearQueries)
        {
            _suppressRefresh = true;
            try
            {
                FindText = string.Empty;
                ReplaceText = string.Empty;
            }
            finally
            {
                _suppressRefresh = false;
            }
        }
        MatchRanges = Array.Empty<Utf16Range>();
        ActiveMatchIndex = null;
        ActiveMatchRange = null;
    }

    public static IReadOnlyList<Utf16Range> ComputeMatches(string text, string query, bool caseSensitive)
    {
        if (string.IsNullOrEmpty(text) || string.IsNullOrEmpty(query))
        {
            return Array.Empty<Utf16Range>();
        }

        var comparison = caseSensitive ? StringComparison.Ordinal : StringComparison.OrdinalIgnoreCase;
        var matches = new List<Utf16Range>();
        var searchStart = 0;
        while (searchStart <= text.Length - query.Length)
        {
            var idx = text.IndexOf(query, searchStart, comparison);
            if (idx < 0)
            {
                break;
            }
            matches.Add(new Utf16Range(idx, query.Length));
            searchStart = idx + query.Length;
        }
        return matches;
    }

    private static int ResolveActiveMatchIndex(IReadOnlyList<Utf16Range> matches, Utf16Range preferredSelection)
    {
        for (var i = 0; i < matches.Count; i++)
        {
            if (matches[i] == preferredSelection)
            {
                return i;
            }
        }
        for (var i = 0; i < matches.Count; i++)
        {
            if (matches[i].Start >= preferredSelection.Start)
            {
                return i;
            }
        }
        return 0;
    }

    private bool SetField<T>(ref T field, T value, [CallerMemberName] string? propertyName = null)
    {
        if (EqualityComparer<T>.Default.Equals(field, value))
        {
            return false;
        }
        field = value;
        OnPropertyChanged(propertyName);
        return true;
    }

    private void OnPropertyChanged([CallerMemberName] string? propertyName = null)
    {
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));
    }
}

public sealed class WorkspaceLayoutState : INotifyPropertyChanged
{
    public const double NarrowMaxWidth = 640.0;
    public const double WideMinWidth = 1024.0;

    private double _windowWidth;
    private bool _isSidebarVisible;
    private bool _isInspectorVisible;
    private bool _isCommandPaletteOpen;
    private string _commandPaletteQuery = string.Empty;
    private bool _isQuickCaptureOpen;
    private bool _isNewFolderDialogOpen;
    private bool _isShareDialogOpen;
    private bool _isExportDialogOpen;
    private bool _isGraphDialogOpen;
    private bool _isOrganizationDialogOpen;
    private bool _isKeymapStudioDialogOpen;
    private string? _selectedFolderId;
    private EditorPresentationMode _editorPresentationMode = EditorPresentationMode.LivePreview;
    private EditorPresentationMode _lastNonSplitEditorMode = EditorPresentationMode.LivePreview;
    private int _editorSelectionStart;
    private int _editorSelectionLength;
    private WorkspaceStore? _attachedStore;
    private Func<bool>? _isAppLocked;
    private string? _lastSelectedItemId;
    private bool _suppressStoreFindRefresh;

    public WorkspaceLayoutState(double initialWidth = 1280.0)
    {
        _windowWidth = initialWidth;
        var bp = ComputeBreakpoint(initialWidth);
        _isSidebarVisible = bp != WorkspaceBreakpoint.Narrow;
        _isInspectorVisible = bp == WorkspaceBreakpoint.Wide;
        FindReplace = new EditorFindReplaceState(this);
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public double WindowWidth => _windowWidth;

    public WorkspaceBreakpoint Breakpoint => ComputeBreakpoint(_windowWidth);

    public bool IsSidebarVisible
    {
        get => _isSidebarVisible;
        set => SetField(ref _isSidebarVisible, value);
    }

    public bool IsInspectorVisible
    {
        get => _isInspectorVisible;
        set => SetField(ref _isInspectorVisible, value);
    }

    public bool IsCommandPaletteOpen
    {
        get => _isCommandPaletteOpen;
        set => SetField(ref _isCommandPaletteOpen, value);
    }

    public string CommandPaletteQuery
    {
        get => _commandPaletteQuery;
        set => SetField(ref _commandPaletteQuery, value);
    }

    public bool IsQuickCaptureOpen
    {
        get => _isQuickCaptureOpen;
        set => SetField(ref _isQuickCaptureOpen, value);
    }

    public bool IsNewFolderDialogOpen
    {
        get => _isNewFolderDialogOpen;
        set => SetField(ref _isNewFolderDialogOpen, value);
    }

    public bool IsShareDialogOpen
    {
        get => _isShareDialogOpen;
        set => SetField(ref _isShareDialogOpen, value);
    }

    public bool IsExportDialogOpen
    {
        get => _isExportDialogOpen;
        set => SetField(ref _isExportDialogOpen, value);
    }

    public bool IsGraphDialogOpen
    {
        get => _isGraphDialogOpen;
        set => SetField(ref _isGraphDialogOpen, value);
    }

    public bool IsOrganizationDialogOpen
    {
        get => _isOrganizationDialogOpen;
        set => SetField(ref _isOrganizationDialogOpen, value);
    }

    public bool IsKeymapStudioDialogOpen
    {
        get => _isKeymapStudioDialogOpen;
        set => SetField(ref _isKeymapStudioDialogOpen, value);
    }

    public string? SelectedFolderId
    {
        get => _selectedFolderId;
        private set => SetField(ref _selectedFolderId, value);
    }

    public EditorPresentationMode EditorPresentationMode
    {
        get => _editorPresentationMode;
        set
        {
            if (SetField(ref _editorPresentationMode, value) && value != EditorPresentationMode.Split)
            {
                _lastNonSplitEditorMode = value;
            }
        }
    }

    public EditorFindReplaceState FindReplace { get; }

    public int EditorSelectionStart
    {
        get => _editorSelectionStart;
        set => SetField(ref _editorSelectionStart, Math.Max(0, value));
    }

    public int EditorSelectionLength
    {
        get => _editorSelectionLength;
        set => SetField(ref _editorSelectionLength, Math.Max(0, value));
    }

    public bool CanUseInEditorFind
    {
        get
        {
            if (_attachedStore is null
                || _isAppLocked?.Invoke() == true
                || _attachedStore.IsAppLocked
                || _attachedStore.IsVaultLockedScreenActive)
            {
                return false;
            }

            if (_attachedStore.SelectedItemDetail is not { } detail)
            {
                return false;
            }

            if (detail.Item.DeletedAt is not null || detail.Item.DecryptionLocked)
            {
                return false;
            }

            if (_attachedStore.IsVaultProtectedItem(detail.Item) && !_attachedStore.IsVaultCurrentlyUnlocked)
            {
                return false;
            }

            return SupportsInEditorFind(detail.Item);
        }
    }

    internal string CurrentDraftContent => _attachedStore?.DraftContent ?? string.Empty;

    public static bool SupportsInEditorFind(FfiItem item)
    {
        ArgumentNullException.ThrowIfNull(item);
        if (item.DecryptionLocked)
        {
            return false;
        }
        return item.Kind switch
        {
            FfiItemKind.Markdown
                or FfiItemKind.Plaintext
                or FfiItemKind.Html
                or FfiItemKind.Json
                or FfiItemKind.Xml => true,
            FfiItemKind.Jsonl => string.IsNullOrEmpty(item.BlobSha256),
            _ => false
        };
    }

    public void AttachStore(WorkspaceStore store, Func<bool>? isAppLocked = null)
    {
        ArgumentNullException.ThrowIfNull(store);
        if (_attachedStore is not null && !ReferenceEquals(_attachedStore, store))
        {
            _attachedStore.PropertyChanged -= OnAttachedStorePropertyChanged;
        }
        if (!ReferenceEquals(_attachedStore, store))
        {
            _attachedStore = store;
            _attachedStore.PropertyChanged += OnAttachedStorePropertyChanged;
        }
        _isAppLocked = isAppLocked;
        ReconcileFindReplaceWithStore();
    }

    public void SetEditorSelection(int start, int length)
    {
        EditorSelectionStart = Math.Max(0, start);
        EditorSelectionLength = Math.Max(0, length);
    }

    public static WorkspaceBreakpoint ComputeBreakpoint(double width)
    {
        if (width < NarrowMaxWidth)
        {
            return WorkspaceBreakpoint.Narrow;
        }
        if (width < WideMinWidth)
        {
            return WorkspaceBreakpoint.Medium;
        }
        return WorkspaceBreakpoint.Wide;
    }

    public void UpdateWindowWidth(double width)
    {
        var previous = Breakpoint;
        if (!SetField(ref _windowWidth, width, nameof(WindowWidth)))
        {
            return;
        }
        var next = Breakpoint;
        if (previous != next)
        {
            OnPropertyChanged(nameof(Breakpoint));
            IsSidebarVisible = next != WorkspaceBreakpoint.Narrow;
            if (next == WorkspaceBreakpoint.Narrow)
            {
                IsInspectorVisible = false;
            }
        }
    }

    public void ToggleSidebar()
    {
        IsSidebarVisible = !IsSidebarVisible;
    }

    public void ToggleInspector()
    {
        IsInspectorVisible = !IsInspectorVisible;
    }

    public void ToggleEditorPreview()
    {
        EditorPresentationMode = _editorPresentationMode switch
        {
            EditorPresentationMode.LivePreview => EditorPresentationMode.Source,
            _ => EditorPresentationMode.LivePreview
        };
    }

    public void ToggleEditorSplit()
    {
        if (_editorPresentationMode == EditorPresentationMode.Split)
        {
            EditorPresentationMode = _lastNonSplitEditorMode;
        }
        else
        {
            _lastNonSplitEditorMode = _editorPresentationMode;
            EditorPresentationMode = EditorPresentationMode.Split;
        }
    }

    public void OpenCommandPalette(string initialQuery = "")
    {
        CommandPaletteQuery = initialQuery;
        IsCommandPaletteOpen = true;
    }

    public void CloseCommandPalette()
    {
        IsCommandPaletteOpen = false;
        CommandPaletteQuery = string.Empty;
    }

    public void OpenQuickCapture()
    {
        IsQuickCaptureOpen = true;
    }

    public void CloseQuickCapture()
    {
        IsQuickCaptureOpen = false;
    }

    public void OpenNewFolderDialog()
    {
        IsNewFolderDialogOpen = true;
    }

    public void CloseNewFolderDialog()
    {
        IsNewFolderDialogOpen = false;
    }

    public void OpenShareDialog()
    {
        IsShareDialogOpen = true;
    }

    public void CloseShareDialog()
    {
        IsShareDialogOpen = false;
    }

    public void OpenExportDialog()
    {
        IsExportDialogOpen = true;
    }

    public void CloseExportDialog()
    {
        IsExportDialogOpen = false;
    }

    public void OpenGraphDialog()
    {
        IsGraphDialogOpen = true;
    }

    public void CloseGraphDialog()
    {
        IsGraphDialogOpen = false;
    }

    public void OpenOrganizationDialog()
    {
        IsOrganizationDialogOpen = true;
    }

    public void CloseOrganizationDialog()
    {
        IsOrganizationDialogOpen = false;
    }

    public void OpenKeymapStudioDialog()
    {
        IsKeymapStudioDialogOpen = true;
    }

    public void CloseKeymapStudioDialog()
    {
        IsKeymapStudioDialogOpen = false;
    }

    public void SelectFolder(string? folderId)
    {
        SelectedFolderId = folderId;
    }

    internal void CommitFindReplaceDraftContent(string updatedContent)
    {
        if (_attachedStore is null || !CanUseInEditorFind)
        {
            return;
        }

        _suppressStoreFindRefresh = true;
        try
        {
            _attachedStore.UpdateDraft(_attachedStore.DraftTitle, updatedContent);
        }
        finally
        {
            _suppressStoreFindRefresh = false;
        }
    }

    private void OnAttachedStorePropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_suppressStoreFindRefresh)
        {
            return;
        }

        if (e.PropertyName is nameof(WorkspaceStore.SelectedItemDetail)
            or nameof(WorkspaceStore.DraftContent)
            or nameof(WorkspaceStore.IsVaultLockedScreenActive)
            or nameof(WorkspaceStore.VaultUnlocked))
        {
            ReconcileFindReplaceWithStore();
        }
    }

    private void ReconcileFindReplaceWithStore()
    {
        if (_attachedStore is null)
        {
            return;
        }

        var currentItemId = _attachedStore.SelectedItemDetail?.Item.Id;
        if (!string.Equals(_lastSelectedItemId, currentItemId, StringComparison.Ordinal))
        {
            _lastSelectedItemId = currentItemId;
            SetEditorSelection(0, 0);
        }

        if (_isAppLocked?.Invoke() == true || _attachedStore.IsAppLocked)
        {
            FindReplace.Clear(closeBar: true, clearQueries: true);
            return;
        }

        if (!CanUseInEditorFind)
        {
            FindReplace.Clear(closeBar: true, clearQueries: false);
            return;
        }

        if (FindReplace.IsVisible || !string.IsNullOrEmpty(FindReplace.FindText))
        {
            FindReplace.RefreshMatches(syncSelection: false);
        }
    }

    private bool SetField<T>(ref T field, T value, [CallerMemberName] string? propertyName = null)
    {
        if (EqualityComparer<T>.Default.Equals(field, value))
        {
            return false;
        }
        field = value;
        OnPropertyChanged(propertyName);
        return true;
    }

    private void OnPropertyChanged([CallerMemberName] string? propertyName = null)
    {
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));
    }
}

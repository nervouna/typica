using System.Collections.Specialized;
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

public enum WorkspacePaneFocus
{
    Sidebar,
    List,
    Editor,
    Inspector
}

public enum EditorPresentationMode
{
    LivePreview,
    Source,
    Split
}

public enum WorkspaceSplitOrientation
{
    None,
    Below,
    Right
}

public enum VimSearchDirection
{
    Forward,
    Backward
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
    private int _focusToken;
    private bool _suppressRefresh;
    private VimSearchDirection _vimSearchDirection = VimSearchDirection.Forward;
    private bool _isBackwardPrompt;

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

    public int FocusToken
    {
        get => _focusToken;
        private set => SetField(ref _focusToken, value);
    }

    public VimSearchDirection VimSearchDirection
    {
        get => _vimSearchDirection;
        set => SetField(ref _vimSearchDirection, value);
    }

    public bool IsBackwardPrompt
    {
        get => _isBackwardPrompt;
        set => SetField(ref _isBackwardPrompt, value);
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

    public bool Open(bool includeReplace = false, bool backward = false)
    {
        if (!_layout.CanUseInEditorFind)
        {
            return false;
        }
        IsVisible = true;
        IsBackwardPrompt = backward;
        if (includeReplace)
        {
            IsReplaceVisible = true;
        }
        FocusToken = unchecked(_focusToken + 1);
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
        IsBackwardPrompt = false;
    }

    public bool Submit(bool reverse = false)
    {
        if (!_layout.CanUseInEditorFind)
        {
            return false;
        }
        if (string.IsNullOrEmpty(_findText))
        {
            return Open(includeReplace: false, backward: _isBackwardPrompt);
        }
        return (_isBackwardPrompt != reverse) ? FindPrevious() : FindNext();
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
        var chosenIndex = ResolveActiveMatchIndex(matches, preferred, backward: syncSelection && _isBackwardPrompt);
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
            IsBackwardPrompt = false;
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

    private static int ResolveActiveMatchIndex(
        IReadOnlyList<Utf16Range> matches,
        Utf16Range preferredSelection,
        bool backward = false)
    {
        for (var i = 0; i < matches.Count; i++)
        {
            if (matches[i] == preferredSelection)
            {
                return i;
            }
        }
        if (backward)
        {
            for (var i = matches.Count - 1; i >= 0; i--)
            {
                if (matches[i].Start <= preferredSelection.Start)
                {
                    return i;
                }
            }
            return matches.Count - 1;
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
    private string? _selectedItemId;
    private WorkspacePaneFocus? _focusedPane;
    private int _focusRequestToken;
    private int _selectionRestoreToken;
    private bool _isEditorFocused;
    private bool _isSearchFocused;
    private EditorPresentationMode _editorPresentationMode = EditorPresentationMode.LivePreview;
    private EditorPresentationMode _lastNonSplitEditorMode = EditorPresentationMode.LivePreview;
    private int _editorSelectionStart;
    private int _editorSelectionLength;
    private WorkspaceStore? _attachedStore;
    private Func<bool>? _isAppLocked;
    private string? _lastSelectedItemId;
    private string? _lockedRedactedItemId;
    private bool _suppressStoreFindRefresh;
    private bool _isApplyingHistoryOrTabTransition;
    private readonly List<string> _openTabItemIds = new();
    private IReadOnlyList<string> _openTabItemIdsSnapshot = Array.Empty<string>();
    private readonly List<string> _navigationBackStack = new();
    private IReadOnlyList<string> _navigationBackStackSnapshot = Array.Empty<string>();
    private readonly List<string> _navigationForwardStack = new();
    private IReadOnlyList<string> _navigationForwardStackSnapshot = Array.Empty<string>();
    private readonly Dictionary<string, string> _tabTitlesByItemId = new(StringComparer.Ordinal);
    private WorkspaceSplitOrientation _splitOrientation = WorkspaceSplitOrientation.None;
    private int _activeSplitPaneIndex;
    private string? _primaryPaneItemId;
    private string? _secondaryPaneItemId;
    private (string? ItemId, int SelectionStart, int SelectionLength) _primaryPaneSelection;
    private (string? ItemId, int SelectionStart, int SelectionLength) _secondaryPaneSelection;
    private bool _isApplyingSplitPaneTransition;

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

    public string? SelectedItemId
    {
        get => _selectedItemId;
        private set
        {
            if (SetField(ref _selectedItemId, value))
            {
                OnPropertyChanged(nameof(ActiveSplitPaneItemId));
            }
        }
    }

    public WorkspaceSplitOrientation SplitOrientation
    {
        get => _splitOrientation;
        private set
        {
            if (SetField(ref _splitOrientation, value))
            {
                OnPropertyChanged(nameof(IsSplitActive));
                OnPropertyChanged(nameof(ActiveSplitPaneItemId));
                OnPropertyChanged(nameof(InactiveSplitPaneItemId));
            }
        }
    }

    public bool IsSplitActive => _splitOrientation != WorkspaceSplitOrientation.None;

    public int ActiveSplitPaneIndex
    {
        get => _activeSplitPaneIndex;
        private set
        {
            if (SetField(ref _activeSplitPaneIndex, value))
            {
                OnPropertyChanged(nameof(ActiveSplitPaneItemId));
                OnPropertyChanged(nameof(InactiveSplitPaneItemId));
            }
        }
    }

    public string? PrimaryPaneItemId
    {
        get => _primaryPaneItemId;
        private set
        {
            if (SetField(ref _primaryPaneItemId, value))
            {
                OnPropertyChanged(nameof(ActiveSplitPaneItemId));
                OnPropertyChanged(nameof(InactiveSplitPaneItemId));
            }
        }
    }

    public string? SecondaryPaneItemId
    {
        get => _secondaryPaneItemId;
        private set
        {
            if (SetField(ref _secondaryPaneItemId, value))
            {
                OnPropertyChanged(nameof(ActiveSplitPaneItemId));
                OnPropertyChanged(nameof(InactiveSplitPaneItemId));
            }
        }
    }

    public string? ActiveSplitPaneItemId => IsSplitActive
        ? (_activeSplitPaneIndex == 0 ? _primaryPaneItemId : _secondaryPaneItemId)
        : _selectedItemId;

    public string? InactiveSplitPaneItemId => IsSplitActive
        ? (_activeSplitPaneIndex == 0 ? _secondaryPaneItemId : _primaryPaneItemId)
        : null;

    public WorkspacePaneFocus? FocusedPane
    {
        get => _focusedPane;
        private set => SetField(ref _focusedPane, value);
    }

    public int FocusRequestToken
    {
        get => _focusRequestToken;
        private set => SetField(ref _focusRequestToken, value);
    }

    public int SelectionRestoreToken
    {
        get => _selectionRestoreToken;
        private set => SetField(ref _selectionRestoreToken, value);
    }

    public bool IsEditorFocused
    {
        get => _isEditorFocused;
        private set => SetField(ref _isEditorFocused, value);
    }

    public bool IsSearchFocused
    {
        get => _isSearchFocused;
        private set => SetField(ref _isSearchFocused, value);
    }

    public IReadOnlyList<string> OpenTabItemIds => _openTabItemIdsSnapshot;

    public IReadOnlyList<string> NavigationBackStack => _navigationBackStackSnapshot;

    public IReadOnlyList<string> NavigationForwardStack => _navigationForwardStackSnapshot;

    public bool CanNavigateBack => _navigationBackStack.Count > 0;

    public bool CanNavigateForward => _navigationForwardStack.Count > 0;

    public IReadOnlyDictionary<string, string> TabTitlesByItemId => _tabTitlesByItemId;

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

    internal int NavigationPruneCount { get; private set; }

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
            _attachedStore.FilterUpdated -= OnAttachedStoreFilterUpdated;
            _attachedStore.ItemsReplaced -= OnAttachedStoreItemsReplaced;
            _attachedStore.Items.CollectionChanged -= OnAttachedStoreItemsCollectionChanged;
            _attachedStore.SuppressAutoSelectOnDelete = null;
        }
        if (!ReferenceEquals(_attachedStore, store))
        {
            _attachedStore = store;
            _attachedStore.PropertyChanged += OnAttachedStorePropertyChanged;
            _attachedStore.FilterUpdated += OnAttachedStoreFilterUpdated;
            _attachedStore.ItemsReplaced += OnAttachedStoreItemsReplaced;
            _attachedStore.Items.CollectionChanged += OnAttachedStoreItemsCollectionChanged;
            _attachedStore.SuppressAutoSelectOnDelete = () => IsSplitActive;
        }
        _isAppLocked = isAppLocked;
        ReconcileNavigationWithStore();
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
        if (!IsSidebarVisible
            && (FocusedPane == WorkspacePaneFocus.Sidebar
                || (Breakpoint == WorkspaceBreakpoint.Narrow && FocusedPane == WorkspacePaneFocus.List)))
        {
            FocusedPane = _selectedItemId is not null ? WorkspacePaneFocus.Editor : null;
        }
    }

    public void ToggleInspector()
    {
        IsInspectorVisible = !IsInspectorVisible;
        if (!IsInspectorVisible && FocusedPane == WorkspacePaneFocus.Inspector)
        {
            FocusedPane = _selectedItemId is not null ? WorkspacePaneFocus.Editor : null;
        }
    }

    public bool FocusPane(WorkspacePaneFocus pane)
    {
        if (IsLayoutAppLocked() || _attachedStore?.IsVaultLockedScreenActive == true)
        {
            ClearTransientFocus();
            return false;
        }

        switch (pane)
        {
            case WorkspacePaneFocus.Sidebar:
                IsEditorFocused = false;
                IsSearchFocused = false;
                IsSidebarVisible = true;
                if (Breakpoint == WorkspaceBreakpoint.Narrow)
                {
                    IsInspectorVisible = false;
                }
                break;

            case WorkspacePaneFocus.List:
                IsEditorFocused = false;
                IsSearchFocused = false;
                if (Breakpoint == WorkspaceBreakpoint.Narrow)
                {
                    IsSidebarVisible = false;
                    IsInspectorVisible = false;
                }
                break;

            case WorkspacePaneFocus.Editor:
                IsSearchFocused = false;
                IsEditorFocused = CanFocusEditor();
                if (Breakpoint == WorkspaceBreakpoint.Narrow)
                {
                    IsSidebarVisible = false;
                    IsInspectorVisible = false;
                }
                break;

            case WorkspacePaneFocus.Inspector:
                IsEditorFocused = false;
                IsSearchFocused = false;
                IsInspectorVisible = true;
                if (Breakpoint == WorkspaceBreakpoint.Narrow)
                {
                    IsSidebarVisible = false;
                }
                break;
        }

        FocusedPane = pane;
        FocusRequestToken = unchecked(_focusRequestToken + 1);
        return true;
    }

    public void NotifySearchFocused()
    {
        if (IsLayoutAppLocked() || _attachedStore?.IsVaultLockedScreenActive == true)
        {
            ClearTransientFocus();
            return;
        }

        IsEditorFocused = false;
        IsSearchFocused = true;
        if (Breakpoint == WorkspaceBreakpoint.Narrow)
        {
            IsSidebarVisible = false;
            IsInspectorVisible = false;
        }
        FocusedPane = WorkspacePaneFocus.List;
        FocusRequestToken = unchecked(_focusRequestToken + 1);
    }

    public void ClearTransientFocus()
    {
        IsEditorFocused = false;
        IsSearchFocused = false;
    }

    public void ResetNavigationAndFocusState()
    {
        FocusedPane = null;
        IsEditorFocused = false;
        IsSearchFocused = false;
        FindReplace.VimSearchDirection = VimSearchDirection.Forward;
        FindReplace.IsBackwardPrompt = false;
        _lockedRedactedItemId = null;
        SelectedItemId = null;

        if (_openTabItemIds.Count > 0)
        {
            _openTabItemIds.Clear();
            PublishOpenTabsChanged();
        }
        if (_navigationBackStack.Count > 0)
        {
            _navigationBackStack.Clear();
            PublishBackStackChanged();
        }
        if (_navigationForwardStack.Count > 0)
        {
            _navigationForwardStack.Clear();
            PublishForwardStackChanged();
        }
        if (_tabTitlesByItemId.Count > 0)
        {
            _tabTitlesByItemId.Clear();
            OnPropertyChanged(nameof(TabTitlesByItemId));
        }

        SplitOrientation = WorkspaceSplitOrientation.None;
        ActiveSplitPaneIndex = 0;
        PrimaryPaneItemId = null;
        SecondaryPaneItemId = null;
        _primaryPaneSelection = default;
        _secondaryPaneSelection = default;
    }

    public T WithoutHistoryRecording<T>(Func<T> body)
    {
        ArgumentNullException.ThrowIfNull(body);
        var previous = _isApplyingHistoryOrTabTransition;
        _isApplyingHistoryOrTabTransition = true;
        try
        {
            return body();
        }
        finally
        {
            _isApplyingHistoryOrTabTransition = previous;
        }
    }

    public bool NavigateBack(Func<string, bool>? selectHandler = null)
    {
        return NavigateHistory(forward: false, selectHandler);
    }

    public bool NavigateForward(Func<string, bool>? selectHandler = null)
    {
        return NavigateHistory(forward: true, selectHandler);
    }

    public string? TabTargetId(bool forward)
    {
        if (_openTabItemIds.Count == 0)
        {
            return null;
        }
        if (_selectedItemId is null)
        {
            return forward ? _openTabItemIds[0] : _openTabItemIds[^1];
        }
        var currentIndex = _openTabItemIds.FindIndex(id => string.Equals(id, _selectedItemId, StringComparison.Ordinal));
        if (currentIndex < 0)
        {
            return forward ? _openTabItemIds[0] : _openTabItemIds[^1];
        }
        var step = forward ? 1 : -1;
        var nextIndex = (currentIndex + step + _openTabItemIds.Count) % _openTabItemIds.Count;
        return _openTabItemIds[nextIndex];
    }

    public bool CloseTab(string? itemId = null, Func<string?, bool>? selectHandler = null)
    {
        var targetId = itemId ?? _selectedItemId;
        if (string.IsNullOrWhiteSpace(targetId))
        {
            return false;
        }

        var removedIndex = _openTabItemIds.FindIndex(id => string.Equals(id, targetId, StringComparison.Ordinal));
        if (removedIndex >= 0)
        {
            _openTabItemIds.RemoveAt(removedIndex);
            PublishOpenTabsChanged();
            if (_tabTitlesByItemId.Remove(targetId))
            {
                OnPropertyChanged(nameof(TabTitlesByItemId));
            }

            if (!string.Equals(targetId, _selectedItemId, StringComparison.Ordinal))
            {
                ClearPaneItemMatching(targetId);
                return true;
            }

            var searchIndex = removedIndex;
            while (_openTabItemIds.Count > 0)
            {
                var fallbackIndex = Math.Min(searchIndex, _openTabItemIds.Count - 1);
                var fallbackId = _openTabItemIds[fallbackIndex];
                var accepted = WithoutHistoryRecording(() =>
                {
                    if (selectHandler is not null)
                    {
                        return selectHandler(fallbackId);
                    }
                    if (_attachedStore is not null)
                    {
                        _attachedStore.SelectItem(fallbackId);
                        return string.Equals(_attachedStore.SelectedItemDetail?.Item.Id, fallbackId, StringComparison.Ordinal);
                    }
                    return false;
                });

                if (accepted)
                {
                    ClearInactivePaneItemMatching(targetId);
                    TrimAdjacentTopHistoryMatchingCurrentSelection();
                    return true;
                }

                RemoveItemFromNavigation(fallbackId);
                searchIndex = fallbackIndex;
            }

            return WithoutHistoryRecording(() =>
            {
                bool cleared;
                if (selectHandler is not null)
                {
                    cleared = selectHandler(null);
                }
                else if (_attachedStore is not null)
                {
                    _attachedStore.SelectItem(null);
                    cleared = _attachedStore.SelectedItemDetail is null;
                }
                else
                {
                    SelectedItemId = null;
                    cleared = true;
                }
                ClearInactivePaneItemMatching(targetId);
                return cleared;
            });
        }

        if (!string.Equals(targetId, _selectedItemId, StringComparison.Ordinal))
        {
            return false;
        }

        if (_tabTitlesByItemId.Remove(targetId))
        {
            OnPropertyChanged(nameof(TabTitlesByItemId));
        }

        return WithoutHistoryRecording(() =>
        {
            bool cleared;
            if (selectHandler is not null)
            {
                cleared = selectHandler(null);
            }
            else if (_attachedStore is not null)
            {
                _attachedStore.SelectItem(null);
                cleared = _attachedStore.SelectedItemDetail is null;
            }
            else
            {
                SelectedItemId = null;
                cleared = true;
            }
            ClearInactivePaneItemMatching(targetId);
            return cleared;
        });
    }

    public string GetTabTitle(string itemId)
    {
        if (string.IsNullOrWhiteSpace(itemId))
        {
            return "Item";
        }

        if (_attachedStore is not null)
        {
            if (_attachedStore.IsVaultLockedScreenActive && _attachedStore.IsItemIdVaultIsolated(itemId))
            {
                return "Item";
            }

            if (_attachedStore.SelectedItemDetail is { } selected
                && string.Equals(selected.Item.Id, itemId, StringComparison.Ordinal))
            {
                if (selected.Item.DecryptionLocked || _attachedStore.IsVaultLockedScreenActive)
                {
                    return "Item";
                }
                if (string.Equals(_selectedItemId, itemId, StringComparison.Ordinal))
                {
                    var draft = _attachedStore.DraftTitle?.Trim() ?? string.Empty;
                    return string.IsNullOrEmpty(draft) ? "Untitled" : draft;
                }
                var detailTitle = selected.Item.Title?.Trim() ?? string.Empty;
                return string.IsNullOrEmpty(detailTitle) ? "Untitled" : detailTitle;
            }

            var listItem = _attachedStore.Items.FirstOrDefault(i => string.Equals(i.Id, itemId, StringComparison.Ordinal));
            if (listItem is not null)
            {
                if (listItem.DecryptionLocked)
                {
                    return "Item";
                }
                var title = listItem.Title?.Trim() ?? string.Empty;
                return string.IsNullOrEmpty(title) ? "Untitled" : title;
            }

            if (_tabTitlesByItemId.TryGetValue(itemId, out var cachedTitle))
            {
                var title = cachedTitle?.Trim() ?? string.Empty;
                return string.IsNullOrEmpty(title) ? "Untitled" : title;
            }

            if (!_attachedStore.IsVaultLockedScreenActive && _attachedStore.TryGetItemDetail(itemId) is { } fetched)
            {
                if (fetched.Item.DecryptionLocked)
                {
                    return "Item";
                }
                var title = fetched.Item.Title?.Trim() ?? string.Empty;
                return string.IsNullOrEmpty(title) ? "Untitled" : title;
            }
        }
        else if (_tabTitlesByItemId.TryGetValue(itemId, out var cachedTitle))
        {
            var title = cachedTitle?.Trim() ?? string.Empty;
            return string.IsNullOrEmpty(title) ? "Untitled" : title;
        }

        return "Item";
    }

    public void RemoveItemFromNavigation(string itemId)
    {
        if (string.IsNullOrWhiteSpace(itemId))
        {
            return;
        }

        var tabsChanged = _openTabItemIds.RemoveAll(id => string.Equals(id, itemId, StringComparison.Ordinal)) > 0;
        var titleRemoved = _tabTitlesByItemId.Remove(itemId);
        ClearPaneItemMatching(itemId);
        var backChanged = FilterHistoryInPlace(_navigationBackStack, itemId);
        var forwardChanged = FilterHistoryInPlace(_navigationForwardStack, itemId);

        if (tabsChanged)
        {
            PublishOpenTabsChanged();
        }
        if (titleRemoved)
        {
            OnPropertyChanged(nameof(TabTitlesByItemId));
        }
        if (backChanged)
        {
            PublishBackStackChanged();
        }
        if (forwardChanged)
        {
            PublishForwardStackChanged();
        }

        TrimAdjacentTopHistoryMatchingCurrentSelection();
    }

    public string GetSplitPaneTitle(int paneIndex)
    {
        var itemId = paneIndex == 0
            ? _primaryPaneItemId
            : paneIndex == 1 ? _secondaryPaneItemId : null;
        if (string.IsNullOrWhiteSpace(itemId))
        {
            return "Empty";
        }
        if (_attachedStore is not null)
        {
            if ((_attachedStore.IsVaultLockedScreenActive || !_attachedStore.IsVaultCurrentlyUnlocked)
                && _attachedStore.IsItemIdVaultIsolated(itemId))
            {
                return "Locked Item";
            }
            if (_attachedStore.SelectedItemDetail is { } selected
                && string.Equals(selected.Item.Id, itemId, StringComparison.Ordinal)
                && selected.Item.DecryptionLocked)
            {
                return "Locked Item";
            }
        }
        return GetTabTitle(itemId);
    }

    public bool SplitWindowBelow() => ApplySplit(WorkspaceSplitOrientation.Below);

    public bool SplitWindowRight() => ApplySplit(WorkspaceSplitOrientation.Right);

    public bool DeleteOtherWindows(Func<string?, bool>? selectHandler = null)
    {
        if (_splitOrientation == WorkspaceSplitOrientation.None
            || IsLayoutAppLocked()
            || _attachedStore?.IsVaultLockedScreenActive == true)
        {
            return false;
        }

        SaveActiveSplitPaneSelection();
        var survivingPaneIndex = _activeSplitPaneIndex;
        var survivingItemId = survivingPaneIndex == 0
            ? (_primaryPaneItemId ?? _selectedItemId)
            : (_secondaryPaneItemId ?? _selectedItemId);
        var survivingSelection = survivingPaneIndex == 0
            ? _primaryPaneSelection
            : _secondaryPaneSelection;
        if (!string.Equals(survivingSelection.ItemId, survivingItemId, StringComparison.Ordinal))
        {
            survivingSelection = (survivingItemId, 0, 0);
        }

        SplitOrientation = WorkspaceSplitOrientation.None;
        ActiveSplitPaneIndex = 0;
        PrimaryPaneItemId = survivingItemId;
        SecondaryPaneItemId = null;
        _primaryPaneSelection = survivingSelection;
        _secondaryPaneSelection = default;

        ApplySplitPaneSelection(survivingItemId, 0, selectHandler);
        FocusActiveEditorPane();
        return true;
    }

    public bool OtherWindow(Func<string?, bool>? selectHandler = null)
    {
        if (_splitOrientation == WorkspaceSplitOrientation.None
            || IsLayoutAppLocked()
            || _attachedStore?.IsVaultLockedScreenActive == true)
        {
            return false;
        }

        var nextIndex = _activeSplitPaneIndex == 0 ? 1 : 0;
        return FocusSplitPane(nextIndex, selectHandler);
    }

    public bool FocusSplitPane(int index, Func<string?, bool>? selectHandler = null)
    {
        if (_splitOrientation == WorkspaceSplitOrientation.None
            || (index != 0 && index != 1)
            || IsLayoutAppLocked()
            || _attachedStore?.IsVaultLockedScreenActive == true)
        {
            return false;
        }

        var targetItemId = index == 0 ? _primaryPaneItemId : _secondaryPaneItemId;
        if (_activeSplitPaneIndex == index)
        {
            FocusActiveEditorPane();
            return true;
        }

        SaveActiveSplitPaneSelection();
        ActiveSplitPaneIndex = index;
        ApplySplitPaneSelection(targetItemId, index, selectHandler);
        FocusActiveEditorPane();
        return true;
    }

    public bool CloseSplitPane(int index, Func<string?, bool>? selectHandler = null)
    {
        if (_splitOrientation == WorkspaceSplitOrientation.None
            || (index != 0 && index != 1)
            || IsLayoutAppLocked()
            || _attachedStore?.IsVaultLockedScreenActive == true)
        {
            return false;
        }

        SaveActiveSplitPaneSelection();
        var survivingPaneIndex = index == 0 ? 1 : 0;
        var survivingItemId = survivingPaneIndex == 0 ? _primaryPaneItemId : _secondaryPaneItemId;
        var survivingSelection = survivingPaneIndex == 0
            ? _primaryPaneSelection
            : _secondaryPaneSelection;
        if (!string.Equals(survivingSelection.ItemId, survivingItemId, StringComparison.Ordinal))
        {
            survivingSelection = (survivingItemId, 0, 0);
        }

        SplitOrientation = WorkspaceSplitOrientation.None;
        ActiveSplitPaneIndex = 0;
        PrimaryPaneItemId = survivingItemId;
        SecondaryPaneItemId = null;
        _primaryPaneSelection = survivingSelection;
        _secondaryPaneSelection = default;

        ApplySplitPaneSelection(survivingItemId, 0, selectHandler);
        FocusActiveEditorPane();
        return true;
    }

    private bool ApplySplit(WorkspaceSplitOrientation orientation)
    {
        if (orientation == WorkspaceSplitOrientation.None
            || IsLayoutAppLocked()
            || _attachedStore?.IsVaultLockedScreenActive == true)
        {
            return false;
        }

        if (_splitOrientation == WorkspaceSplitOrientation.None)
        {
            PrimaryPaneItemId = _selectedItemId;
            SecondaryPaneItemId = _selectedItemId;
            ActiveSplitPaneIndex = 0;
            var snapshot = (_selectedItemId, _editorSelectionStart, _editorSelectionLength);
            _primaryPaneSelection = snapshot;
            _secondaryPaneSelection = snapshot;
        }
        else
        {
            SaveActiveSplitPaneSelection();
        }

        SplitOrientation = orientation;
        FocusActiveEditorPane();
        return true;
    }

    private void ApplySplitPaneSelection(
        string? targetItemId,
        int paneIndex,
        Func<string?, bool>? selectHandler)
    {
        var targetSelection = paneIndex == 0 ? _primaryPaneSelection : _secondaryPaneSelection;
        var previousSplitTransition = _isApplyingSplitPaneTransition;
        _isApplyingSplitPaneTransition = true;
        try
        {
            if (string.Equals(_selectedItemId, targetItemId, StringComparison.Ordinal)
                && string.Equals(_attachedStore?.SelectedItemDetail?.Item.Id, targetItemId, StringComparison.Ordinal))
            {
                RestoreEditorSelection(targetSelection, targetItemId);
                return;
            }

            var accepted = WithoutHistoryRecording(() =>
            {
                if (selectHandler is not null)
                {
                    return selectHandler(targetItemId);
                }
                if (_attachedStore is not null)
                {
                    if (string.IsNullOrWhiteSpace(targetItemId))
                    {
                        _attachedStore.SelectItem(null);
                        return _attachedStore.SelectedItemDetail is null;
                    }
                    if (!_attachedStore.IsItemSelectable(targetItemId))
                    {
                        return false;
                    }
                    _attachedStore.SelectItem(targetItemId);
                    return string.Equals(_attachedStore.SelectedItemDetail?.Item.Id, targetItemId, StringComparison.Ordinal);
                }
                SelectedItemId = targetItemId;
                return true;
            });

            if (accepted)
            {
                RestoreEditorSelection(targetSelection, targetItemId);
                return;
            }

            if (!string.IsNullOrWhiteSpace(targetItemId))
            {
                if (paneIndex == 0)
                {
                    PrimaryPaneItemId = null;
                    _primaryPaneSelection = default;
                }
                else
                {
                    SecondaryPaneItemId = null;
                    _secondaryPaneSelection = default;
                }
                RemoveItemFromNavigation(targetItemId);
                WithoutHistoryRecording(() =>
                {
                    if (selectHandler is not null)
                    {
                        return selectHandler(null);
                    }
                    if (_attachedStore is not null)
                    {
                        _attachedStore.SelectItem(null);
                        return _attachedStore.SelectedItemDetail is null;
                    }
                    SelectedItemId = null;
                    return true;
                });
                SetEditorSelection(0, 0);
            }
        }
        finally
        {
            _isApplyingSplitPaneTransition = previousSplitTransition;
        }
    }

    private void SaveActiveSplitPaneSelection()
    {
        var paneIndex = IsSplitActive ? _activeSplitPaneIndex : 0;
        var paneItemId = IsSplitActive
            ? (paneIndex == 0 ? _primaryPaneItemId : _secondaryPaneItemId)
            : _selectedItemId;
        var snapshot = (paneItemId, _editorSelectionStart, _editorSelectionLength);
        if (paneIndex == 0)
        {
            _primaryPaneSelection = snapshot;
        }
        else if (paneIndex == 1)
        {
            _secondaryPaneSelection = snapshot;
        }
    }

    private void RestoreEditorSelection(
        (string? ItemId, int SelectionStart, int SelectionLength) selection,
        string? expectedItemId)
    {
        if (expectedItemId is not null && string.Equals(selection.ItemId, expectedItemId, StringComparison.Ordinal))
        {
            SetEditorSelection(selection.SelectionStart, selection.SelectionLength);
        }
        else
        {
            SetEditorSelection(0, 0);
        }
        SelectionRestoreToken = unchecked(_selectionRestoreToken + 1);
    }

    private void FocusActiveEditorPane()
    {
        IsSearchFocused = false;
        IsEditorFocused = CanFocusEditor();
        if (Breakpoint == WorkspaceBreakpoint.Narrow)
        {
            IsSidebarVisible = false;
            IsInspectorVisible = false;
        }
        FocusedPane = WorkspacePaneFocus.Editor;
        FocusRequestToken = unchecked(_focusRequestToken + 1);
    }

    private void ClearPaneItemMatching(string itemId)
    {
        if (string.Equals(_primaryPaneItemId, itemId, StringComparison.Ordinal))
        {
            PrimaryPaneItemId = null;
            _primaryPaneSelection = default;
        }
        if (string.Equals(_secondaryPaneItemId, itemId, StringComparison.Ordinal))
        {
            SecondaryPaneItemId = null;
            _secondaryPaneSelection = default;
        }
    }

    private void ClearInactivePaneItemMatching(string itemId)
    {
        if (_activeSplitPaneIndex == 0 && string.Equals(_secondaryPaneItemId, itemId, StringComparison.Ordinal))
        {
            SecondaryPaneItemId = null;
            _secondaryPaneSelection = default;
        }
        else if (_activeSplitPaneIndex == 1 && string.Equals(_primaryPaneItemId, itemId, StringComparison.Ordinal))
        {
            PrimaryPaneItemId = null;
            _primaryPaneSelection = default;
        }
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
        if (IsLayoutAppLocked())
        {
            ResetNavigationAndFocusState();
            FindReplace.Clear(closeBar: true, clearQueries: true);
            return;
        }

        if (_attachedStore is not null)
        {
            if (e.PropertyName == nameof(WorkspaceStore.IsVaultLockedScreenActive))
            {
                if (_attachedStore.IsVaultLockedScreenActive)
                {
                    ClearTransientFocus();
                    SanitizeVaultTabTitles();
                }
                else
                {
                    ReconcileNavigationWithStore();
                }
            }
            else if (e.PropertyName == nameof(WorkspaceStore.VaultUnlocked))
            {
                ReconcileNavigationWithStore();
            }
            else if (e.PropertyName == nameof(WorkspaceStore.SelectedItemDetail))
            {
                if (_attachedStore.IsRedactingForLock)
                {
                    _lockedRedactedItemId ??= _selectedItemId;
                    SelectedItemId = null;
                    ClearTransientFocus();
                    SanitizeVaultTabTitles();
                }
                else
                {
                    ReconcileSelectedItemWithStore();
                }
            }
            else if (e.PropertyName == nameof(WorkspaceStore.DraftTitle))
            {
                if (_selectedItemId is not null)
                {
                    OnPropertyChanged(nameof(TabTitlesByItemId));
                }
            }
        }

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

    private void OnAttachedStoreItemsCollectionChanged(object? sender, NotifyCollectionChangedEventArgs e)
    {
        if (_attachedStore?.IsReplacingItems == true)
        {
            return;
        }
        PruneInvalidNavigationItems(clearStoreSelectionIfInvalid: false);
    }

    private void OnAttachedStoreItemsReplaced()
    {
        PruneInvalidNavigationItems(clearStoreSelectionIfInvalid: false);
    }

    private void OnAttachedStoreFilterUpdated()
    {
        PruneInvalidNavigationItems(clearStoreSelectionIfInvalid: true);
    }

    private bool IsLayoutAppLocked()
    {
        return _isAppLocked?.Invoke() == true || _attachedStore?.IsAppLocked == true;
    }

    private bool CanFocusEditor()
    {
        if (_attachedStore is null || IsLayoutAppLocked() || _attachedStore.IsVaultLockedScreenActive)
        {
            return false;
        }
        if (_attachedStore.SelectedItemDetail is not { } detail)
        {
            return false;
        }
        return !detail.Item.DecryptionLocked && detail.Item.DeletedAt is null;
    }

    private void ReconcileNavigationWithStore()
    {
        if (_attachedStore is null)
        {
            return;
        }
        if (IsLayoutAppLocked())
        {
            ResetNavigationAndFocusState();
            return;
        }
        if (_attachedStore.IsVaultLockedScreenActive)
        {
            ClearTransientFocus();
            SanitizeVaultTabTitles();
            return;
        }
        PruneInvalidNavigationItems(clearStoreSelectionIfInvalid: false);
        ReconcileSelectedItemWithStore();
    }

    private void ReconcileSelectedItemWithStore()
    {
        if (_attachedStore is null || IsLayoutAppLocked() || _attachedStore.IsVaultLockedScreenActive || _attachedStore.IsRedactingForLock)
        {
            return;
        }

        var detail = _attachedStore.SelectedItemDetail;
        if (detail is not null && detail.Item.DeletedAt is not null && !_attachedStore.TrashOnlyFilter)
        {
            return;
        }

        var nextId = detail?.Item.Id;
        var previousId = _selectedItemId;
        var changed = !string.Equals(previousId, nextId, StringComparison.Ordinal);

        if (changed && !_isApplyingHistoryOrTabTransition)
        {
            if (previousId is null
                && nextId is not null
                && string.Equals(_lockedRedactedItemId, nextId, StringComparison.Ordinal))
            {
                _lockedRedactedItemId = null;
            }
            else
            {
                _lockedRedactedItemId = null;
                if (_navigationForwardStack.Count > 0)
                {
                    _navigationForwardStack.Clear();
                    PublishForwardStackChanged();
                }

                if (previousId is not null
                    && _attachedStore.IsItemSelectable(previousId)
                    && (_navigationBackStack.Count == 0
                        || !string.Equals(_navigationBackStack[^1], previousId, StringComparison.Ordinal)))
                {
                    _navigationBackStack.Add(previousId);
                    PublishBackStackChanged();
                }
            }
        }
        else if (nextId is not null)
        {
            _lockedRedactedItemId = null;
        }

        SelectedItemId = nextId;
        if (IsSplitActive)
        {
            if (changed)
            {
                if (_activeSplitPaneIndex == 0)
                {
                    PrimaryPaneItemId = nextId;
                }
                else
                {
                    SecondaryPaneItemId = nextId;
                }
            }
        }
        else
        {
            PrimaryPaneItemId = nextId;
            SecondaryPaneItemId = null;
            ActiveSplitPaneIndex = 0;
        }

        if (changed && !_isApplyingSplitPaneTransition)
        {
            if (IsSplitActive)
            {
                if (_activeSplitPaneIndex == 0)
                {
                    _primaryPaneSelection = (nextId, 0, 0);
                }
                else
                {
                    _secondaryPaneSelection = (nextId, 0, 0);
                }
            }
            else
            {
                _primaryPaneSelection = (nextId, 0, 0);
                _secondaryPaneSelection = default;
            }
        }

        if (nextId is not null)
        {
            if (!_openTabItemIds.Contains(nextId, StringComparer.Ordinal))
            {
                _openTabItemIds.Add(nextId);
                PublishOpenTabsChanged();
            }

            if (detail is not null
                && !detail.Item.DecryptionLocked
                && (!string.IsNullOrEmpty(detail.Item.Title) || !_tabTitlesByItemId.ContainsKey(nextId)))
            {
                if (!_tabTitlesByItemId.TryGetValue(nextId, out var existingTitle)
                    || !string.Equals(existingTitle, detail.Item.Title, StringComparison.Ordinal))
                {
                    _tabTitlesByItemId[nextId] = detail.Item.Title;
                    OnPropertyChanged(nameof(TabTitlesByItemId));
                }
            }
        }

        if (nextId is null || detail?.Item.DecryptionLocked == true || detail?.Item.DeletedAt is not null)
        {
            IsEditorFocused = false;
        }

        if (_isApplyingHistoryOrTabTransition && !_isApplyingSplitPaneTransition)
        {
            TrimAdjacentTopHistoryMatchingCurrentSelection();
        }
    }

    private void PruneInvalidNavigationItems(bool clearStoreSelectionIfInvalid)
    {
        if (_attachedStore is null || IsLayoutAppLocked() || _attachedStore.IsVaultLockedScreenActive || _attachedStore.IsRedactingForLock)
        {
            return;
        }

        NavigationPruneCount++;

        var itemsById = new Dictionary<string, FfiItem>(StringComparer.Ordinal);
        foreach (var item in _attachedStore.Items)
        {
            itemsById[item.Id] = item;
        }

        var trackedIds = new HashSet<string>(_openTabItemIds, StringComparer.Ordinal);
        trackedIds.UnionWith(_navigationBackStack);
        trackedIds.UnionWith(_navigationForwardStack);
        if (_selectedItemId is not null)
        {
            trackedIds.Add(_selectedItemId);
        }
        if (_primaryPaneItemId is not null)
        {
            trackedIds.Add(_primaryPaneItemId);
        }
        if (_secondaryPaneItemId is not null)
        {
            trackedIds.Add(_secondaryPaneItemId);
        }

        var titlesUpdated = false;
        foreach (var itemId in trackedIds)
        {
            if (itemsById.TryGetValue(itemId, out var item))
            {
                if (item.DeletedAt is not null && !_attachedStore.TrashOnlyFilter)
                {
                    RemovePrunedItem(itemId, clearStoreSelectionIfInvalid);
                }
                else if (!item.DecryptionLocked
                         && (!_tabTitlesByItemId.TryGetValue(itemId, out var existing)
                             || !string.Equals(existing, item.Title, StringComparison.Ordinal)))
                {
                    _tabTitlesByItemId[itemId] = item.Title;
                    titlesUpdated = true;
                }
            }
            else if (_attachedStore.TryGetItemDetail(itemId) is { } detail
                     && (detail.Item.DeletedAt is null || _attachedStore.TrashOnlyFilter))
            {
                if (!detail.Item.DecryptionLocked
                    && (!_tabTitlesByItemId.TryGetValue(itemId, out var existing)
                        || !string.Equals(existing, detail.Item.Title, StringComparison.Ordinal)))
                {
                    _tabTitlesByItemId[itemId] = detail.Item.Title;
                    titlesUpdated = true;
                }
            }
            else
            {
                RemovePrunedItem(itemId, clearStoreSelectionIfInvalid);
            }
        }

        if (titlesUpdated)
        {
            OnPropertyChanged(nameof(TabTitlesByItemId));
        }
    }

    private void RemovePrunedItem(string itemId, bool clearStoreSelectionIfInvalid)
    {
        RemoveItemFromNavigation(itemId);
        if (string.Equals(_selectedItemId, itemId, StringComparison.Ordinal))
        {
            SelectedItemId = null;
            IsEditorFocused = false;
        }
        if (clearStoreSelectionIfInvalid
            && _attachedStore is not null
            && string.Equals(_attachedStore.SelectedItemDetail?.Item.Id, itemId, StringComparison.Ordinal))
        {
            WithoutHistoryRecording(() =>
            {
                _attachedStore.SelectItem(null);
                return true;
            });
        }
    }

    private void SanitizeVaultTabTitles()
    {
        if (_attachedStore is null)
        {
            return;
        }

        var trackedIds = new HashSet<string>(_openTabItemIds, StringComparer.Ordinal);
        if (_primaryPaneItemId is not null)
        {
            trackedIds.Add(_primaryPaneItemId);
        }
        if (_secondaryPaneItemId is not null)
        {
            trackedIds.Add(_secondaryPaneItemId);
        }
        if (trackedIds.Count == 0)
        {
            return;
        }

        var changed = false;
        foreach (var tabId in trackedIds)
        {
            if (_attachedStore.TryGetItemDetail(tabId) is { } detail && !detail.Item.DecryptionLocked)
            {
                if (!_tabTitlesByItemId.TryGetValue(tabId, out var existing)
                    || !string.Equals(existing, detail.Item.Title, StringComparison.Ordinal))
                {
                    _tabTitlesByItemId[tabId] = detail.Item.Title;
                    changed = true;
                }
            }
            else if (_attachedStore.IsItemIdVaultIsolated(tabId))
            {
                if (_tabTitlesByItemId.Remove(tabId))
                {
                    changed = true;
                }
            }
        }

        if (changed)
        {
            OnPropertyChanged(nameof(TabTitlesByItemId));
        }
    }

    private bool NavigateHistory(bool forward, Func<string, bool>? selectHandler)
    {
        var sourceStack = forward ? _navigationForwardStack : _navigationBackStack;
        if (sourceStack.Count == 0)
        {
            return false;
        }

        var previousId = _selectedItemId;
        var sourceChanged = false;
        while (sourceStack.Count > 0)
        {
            var candidate = sourceStack[^1];
            sourceStack.RemoveAt(sourceStack.Count - 1);
            sourceChanged = true;

            if (string.Equals(candidate, previousId, StringComparison.Ordinal))
            {
                continue;
            }

            var accepted = WithoutHistoryRecording(() =>
            {
                if (selectHandler is not null)
                {
                    return selectHandler(candidate);
                }
                if (_attachedStore is not null)
                {
                    if (!_attachedStore.IsItemSelectable(candidate))
                    {
                        return false;
                    }
                    _attachedStore.SelectItem(candidate);
                    return string.Equals(_attachedStore.SelectedItemDetail?.Item.Id, candidate, StringComparison.Ordinal);
                }
                return false;
            });

            if (accepted)
            {
                if (previousId is not null)
                {
                    var oppositeStack = forward ? _navigationBackStack : _navigationForwardStack;
                    if (oppositeStack.Count == 0 || !string.Equals(oppositeStack[^1], previousId, StringComparison.Ordinal))
                    {
                        oppositeStack.Add(previousId);
                    }
                }
                TrimAdjacentTopHistoryMatchingCurrentSelection();
                PublishBackStackChanged();
                PublishForwardStackChanged();
                return true;
            }

            RemoveItemFromNavigation(candidate);
        }

        if (sourceChanged)
        {
            if (forward)
            {
                PublishForwardStackChanged();
            }
            else
            {
                PublishBackStackChanged();
            }
        }
        return false;
    }

    private void TrimAdjacentTopHistoryMatchingCurrentSelection()
    {
        if (_selectedItemId is not { } currentId)
        {
            return;
        }

        var backChanged = false;
        while (_navigationBackStack.Count > 0 && string.Equals(_navigationBackStack[^1], currentId, StringComparison.Ordinal))
        {
            _navigationBackStack.RemoveAt(_navigationBackStack.Count - 1);
            backChanged = true;
        }
        if (backChanged)
        {
            PublishBackStackChanged();
        }

        var forwardChanged = false;
        while (_navigationForwardStack.Count > 0 && string.Equals(_navigationForwardStack[^1], currentId, StringComparison.Ordinal))
        {
            _navigationForwardStack.RemoveAt(_navigationForwardStack.Count - 1);
            forwardChanged = true;
        }
        if (forwardChanged)
        {
            PublishForwardStackChanged();
        }
    }

    private static bool FilterHistoryInPlace(List<string> stack, string removingId)
    {
        var next = new List<string>(stack.Count);
        foreach (var id in stack)
        {
            if (string.Equals(id, removingId, StringComparison.Ordinal))
            {
                continue;
            }
            if (next.Count == 0 || !string.Equals(next[^1], id, StringComparison.Ordinal))
            {
                next.Add(id);
            }
        }

        if (next.Count == stack.Count && next.SequenceEqual(stack, StringComparer.Ordinal))
        {
            return false;
        }

        stack.Clear();
        stack.AddRange(next);
        return true;
    }

    private void PublishOpenTabsChanged()
    {
        _openTabItemIdsSnapshot = _openTabItemIds.ToArray();
        OnPropertyChanged(nameof(OpenTabItemIds));
    }

    private void PublishBackStackChanged()
    {
        _navigationBackStackSnapshot = _navigationBackStack.ToArray();
        OnPropertyChanged(nameof(NavigationBackStack));
        OnPropertyChanged(nameof(CanNavigateBack));
    }

    private void PublishForwardStackChanged()
    {
        _navigationForwardStackSnapshot = _navigationForwardStack.ToArray();
        OnPropertyChanged(nameof(NavigationForwardStack));
        OnPropertyChanged(nameof(CanNavigateForward));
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

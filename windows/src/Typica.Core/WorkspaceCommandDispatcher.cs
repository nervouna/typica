using Typica.Core.Ffi;

namespace Typica.Core;

public sealed class WorkspaceCommandDispatcher
{
    private readonly WorkspaceStore _store;
    private readonly WorkspaceLayoutState _layout;
    private readonly Action? _onFocusSearch;
    private readonly Action? _onOpenThemeStudio;
    private readonly Action? _onOpenSecurityCenter;
    private readonly Action? _onLockWorkspace;
    private readonly Action? _onLockVault;
    private readonly Func<bool>? _isAppLocked;

    public WorkspaceCommandDispatcher(
        WorkspaceStore store,
        WorkspaceLayoutState layout,
        Action? onFocusSearch = null,
        Action? onOpenThemeStudio = null,
        Action? onOpenSecurityCenter = null,
        Action? onLockWorkspace = null,
        Action? onLockVault = null,
        Func<bool>? isAppLocked = null)
    {
        _store = store ?? throw new ArgumentNullException(nameof(store));
        _layout = layout ?? throw new ArgumentNullException(nameof(layout));
        _onFocusSearch = onFocusSearch;
        _onOpenThemeStudio = onOpenThemeStudio;
        _onOpenSecurityCenter = onOpenSecurityCenter;
        _onLockWorkspace = onLockWorkspace;
        _onLockVault = onLockVault;
        _isAppLocked = isAppLocked;

        _layout.AttachStore(_store, _isAppLocked);
        _store.FilterUpdated += SyncLayoutFromStore;
        SyncLayoutFromStore();
    }

    public event Action<string>? ExportRequested;

    public static bool SupportsInEditorFind(FfiItem item) => WorkspaceLayoutState.SupportsInEditorFind(item);

    public static string? ResolveAcceleratorCommand(
        string commandId,
        FfiKeymapMode keymapMode,
        bool isRichEditFocused,
        bool isModalDialogOpen)
    {
        if (string.IsNullOrWhiteSpace(commandId))
        {
            return null;
        }
        if (string.Equals(commandId, "nav.close_tab", StringComparison.Ordinal))
        {
            return keymapMode == FfiKeymapMode.Emacs && isRichEditFocused ? null : commandId;
        }
        if (string.Equals(commandId, "item.save", StringComparison.Ordinal))
        {
            if (keymapMode != FfiKeymapMode.Emacs)
            {
                return commandId;
            }
            return isModalDialogOpen || isRichEditFocused ? null : "emacs.isearch_forward";
        }
        if (string.Equals(commandId, "emacs.isearch_backward", StringComparison.Ordinal))
        {
            return keymapMode != FfiKeymapMode.Emacs || isModalDialogOpen || isRichEditFocused
                ? null
                : commandId;
        }
        return commandId;
    }

    public bool Execute(string commandId)
    {
        if (string.IsNullOrWhiteSpace(commandId) || _isAppLocked?.Invoke() == true || _store.IsAppLocked)
        {
            return false;
        }

        switch (commandId.Trim())
        {
            case "nav.command_palette":
            case "emacs.execute_extended_command":
                _layout.OpenCommandPalette();
                return true;

            case "nav.toggle_sidebar":
                _layout.ToggleSidebar();
                _layout.CloseCommandPalette();
                return true;

            case "nav.toggle_inspector":
                _layout.ToggleInspector();
                _layout.CloseCommandPalette();
                return true;

            case "nav.quick_open":
            case "emacs.find_file":
                _layout.OpenCommandPalette();
                return true;

            case "nav.search":
                _layout.CloseCommandPalette();
                if (_store.IsVaultLockedScreenActive)
                {
                    return false;
                }
                _layout.NotifySearchFocused();
                _onFocusSearch?.Invoke();
                return true;

            case "nav.focus_sidebar":
                _layout.CloseCommandPalette();
                return FocusPane(WorkspacePaneFocus.Sidebar);

            case "nav.focus_list":
                _layout.CloseCommandPalette();
                return FocusPane(WorkspacePaneFocus.List);

            case "nav.focus_editor":
                _layout.CloseCommandPalette();
                return FocusPane(WorkspacePaneFocus.Editor);

            case "nav.focus_inspector":
                _layout.CloseCommandPalette();
                return FocusPane(WorkspacePaneFocus.Inspector);

            case "nav.back":
                _layout.CloseCommandPalette();
                return NavigateBack();

            case "nav.forward":
                _layout.CloseCommandPalette();
                return NavigateForward();

            case "nav.next_tab":
            case "emacs.switch_buffer":
                _layout.CloseCommandPalette();
                return CycleTab(forward: true);

            case "nav.prev_tab":
                _layout.CloseCommandPalette();
                return CycleTab(forward: false);

            case "nav.close_tab":
            case "emacs.kill_buffer":
                _layout.CloseCommandPalette();
                return CloseTab();

            case "editor.find":
                _layout.CloseCommandPalette();
                if (_store.IsVaultLockedScreenActive)
                {
                    _layout.FindReplace.Close();
                    return false;
                }
                if (_layout.CanUseInEditorFind)
                {
                    return _layout.FindReplace.Open(includeReplace: false);
                }
                _layout.FindReplace.Close();
                _layout.NotifySearchFocused();
                _onFocusSearch?.Invoke();
                return true;

            case "editor.find_next":
                _layout.CloseCommandPalette();
                if (!_layout.CanUseInEditorFind)
                {
                    return false;
                }
                if (string.IsNullOrEmpty(_layout.FindReplace.FindText))
                {
                    return _layout.FindReplace.Open(includeReplace: false);
                }
                return _layout.FindReplace.FindNext();

            case "editor.find_prev":
                _layout.CloseCommandPalette();
                if (!_layout.CanUseInEditorFind)
                {
                    return false;
                }
                if (string.IsNullOrEmpty(_layout.FindReplace.FindText))
                {
                    return _layout.FindReplace.Open(includeReplace: false);
                }
                return _layout.FindReplace.FindPrevious();

            case "emacs.isearch_forward":
                return HandleEmacsIsearch(forward: true);

            case "emacs.isearch_backward":
                return HandleEmacsIsearch(forward: false);

            case "vim.search_forward":
                return HandleVimSearchPrompt(VimSearchDirection.Forward);

            case "vim.search_backward":
                return HandleVimSearchPrompt(VimSearchDirection.Backward);

            case "vim.search_next":
                return HandleVimSearchStep(reverse: false);

            case "vim.search_prev":
                return HandleVimSearchStep(reverse: true);

            case "editor.replace":
                _layout.CloseCommandPalette();
                if (!_layout.CanUseInEditorFind)
                {
                    return false;
                }
                if (!_layout.FindReplace.IsVisible)
                {
                    return _layout.FindReplace.Open(includeReplace: true);
                }
                _layout.FindReplace.IsBackwardPrompt = false;
                _layout.FindReplace.IsReplaceVisible = true;
                if (!string.IsNullOrEmpty(_layout.FindReplace.FindText))
                {
                    return _layout.FindReplace.ReplaceCurrent();
                }
                return true;

            case "editor.toggle_preview":
            case "emacs.toggle_preview":
                _layout.ToggleEditorPreview();
                _layout.CloseCommandPalette();
                return true;

            case "editor.toggle_split":
                _layout.ToggleEditorSplit();
                _layout.CloseCommandPalette();
                return true;

            case "emacs.split_window_below":
                _layout.CloseCommandPalette();
                return SplitWindowBelow();

            case "emacs.split_window_right":
                _layout.CloseCommandPalette();
                return SplitWindowRight();

            case "emacs.delete_other_windows":
                _layout.CloseCommandPalette();
                return DeleteOtherWindows();

            case "emacs.other_window":
                _layout.CloseCommandPalette();
                return OtherWindow();

            case "graph.open":
                _layout.CloseCommandPalette();
                _layout.OpenGraphDialog();
                return true;

            case "item.new":
                _layout.CloseCommandPalette();
                return CreateEmptyItemInActiveScope() is not null;

            case "item.quick_capture":
                _layout.CloseCommandPalette();
                _layout.OpenQuickCapture();
                return true;

            case "item.save":
            case "emacs.save_buffer":
                _layout.CloseCommandPalette();
                return _store.SaveDraft();

            case "item.pin_toggle":
                _layout.CloseCommandPalette();
                return _store.TogglePinSelectedItem();

            case "item.revisions":
                if (_store.IsVaultLockedScreenActive)
                {
                    return false;
                }
                _layout.IsInspectorVisible = true;
                _store.RefreshSelectedItemRevisions();
                _layout.CloseCommandPalette();
                return true;

            case "item.share":
                _layout.CloseCommandPalette();
                if (_store.SelectedItemDetail is not { } selectedDetail
                    || _store.IsVaultLockedScreenActive
                    || selectedDetail.Item.DecryptionLocked)
                {
                    return false;
                }
                if (selectedDetail.Item.EncryptionMode != FfiEncryptionMode.E2eeV1
                    && _store.HasUnsavedChanges
                    && !_store.SaveDraft())
                {
                    return false;
                }
                _layout.OpenShareDialog();
                return true;

            case "item.export":
                _layout.CloseCommandPalette();
                if (_store.IsVaultLockedScreenActive)
                {
                    return false;
                }
                if (_store.PendingRemoteKeymapOverrides is { } pendingKeymap)
                {
                    var commandsText = pendingKeymap.SensitiveCommands.Count == 0
                        ? "sensitive commands"
                        : string.Join(", ", pendingKeymap.SensitiveCommands);
                    _store.SetLastError($"Remote keymap overrides pending approval ({commandsText}) block item.export.");
                    return false;
                }
                if (_store.SelectedItemDetail is not { } exportDetail
                    || exportDetail.Item.DeletedAt is not null
                    || exportDetail.Item.DecryptionLocked)
                {
                    return false;
                }
                if (_store.IsVaultProtectedItem(exportDetail.Item) && !_store.IsVaultCurrentlyUnlocked)
                {
                    _store.SetLastError("Unlock Privacy Vault before exporting this item.");
                    return false;
                }
                if (_store.HasUnsavedChanges && !_store.SaveDraft())
                {
                    return false;
                }
                _layout.OpenExportDialog();
                ExportRequested?.Invoke(exportDetail.Item.Id);
                return true;

            case "item.delete":
                _layout.CloseCommandPalette();
                return _store.DeleteSelectedItem();

            case "folder.new":
                _layout.CloseCommandPalette();
                _layout.OpenNewFolderDialog();
                return true;

            case "folder.manage":
                _layout.CloseCommandPalette();
                _layout.OpenOrganizationDialog();
                return true;

            case "trash.open":
                _layout.CloseCommandPalette();
                _store.SelectTrashFilter();
                return true;

            case "studio.keymap":
                _layout.CloseCommandPalette();
                _layout.OpenKeymapStudioDialog();
                return true;

            case "sync.trigger":
                _layout.CloseCommandPalette();
                _ = _store.TriggerBackgroundSyncAsync();
                return true;

            case "app.theme_studio":
                _layout.CloseCommandPalette();
                if (_onOpenThemeStudio is null)
                {
                    return false;
                }
                _onOpenThemeStudio.Invoke();
                return true;

            case "app.security_center":
            case "app.settings":
                _layout.CloseCommandPalette();
                if (_onOpenSecurityCenter is not null)
                {
                    _onOpenSecurityCenter.Invoke();
                    return true;
                }
                if (_onOpenThemeStudio is not null)
                {
                    _onOpenThemeStudio.Invoke();
                    return true;
                }
                return false;

            case "app.lock_workspace":
                _layout.CloseCommandPalette();
                if (_onLockWorkspace is not null)
                {
                    _onLockWorkspace.Invoke();
                }
                else if (_onLockVault is not null)
                {
                    _onLockVault.Invoke();
                }
                else
                {
                    _store.LockVault();
                }
                _layout.FindReplace.Clear(closeBar: true, clearQueries: false);
                if (_isAppLocked?.Invoke() == true || _store.IsAppLocked)
                {
                    _layout.ResetNavigationAndFocusState();
                }
                return true;

            case "app.lock_vault":
                _layout.CloseCommandPalette();
                if (_onLockVault is not null)
                {
                    _onLockVault.Invoke();
                }
                else
                {
                    _store.LockVault();
                }
                _layout.FindReplace.Clear(closeBar: true, clearQueries: false);
                return true;

            default:
                return false;
        }
    }

    public bool CommitPendingDraftIfNeeded()
    {
        if (_store.SelectedItemDetail is not { } detail)
        {
            return true;
        }
        if (detail.Item.DecryptionLocked || _store.IsVaultLockedScreenActive)
        {
            return true;
        }
        if (_store.ActiveConflict is { } conflict)
        {
            _store.SetLastError(string.IsNullOrWhiteSpace(conflict.Message)
                ? "Resolve the active conflict before continuing."
                : conflict.Message);
            return false;
        }
        if (!_store.HasUnsavedChanges)
        {
            return true;
        }
        return _store.SaveDraft();
    }

    public bool SelectItem(string? itemId)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }

        if (string.IsNullOrWhiteSpace(itemId))
        {
            if (_layout.SelectedItemId is null && _store.SelectedItemDetail is null)
            {
                return true;
            }
            if (!CommitPendingDraftIfNeeded())
            {
                return false;
            }
            _store.SelectItem(null);
            return true;
        }

        if (!_store.IsItemSelectable(itemId))
        {
            _layout.RemoveItemFromNavigation(itemId);
            if (string.Equals(_layout.SelectedItemId, itemId, StringComparison.Ordinal))
            {
                _layout.WithoutHistoryRecording(() =>
                {
                    _store.SelectItem(null);
                    return true;
                });
            }
            return false;
        }

        if (string.Equals(itemId, _layout.SelectedItemId, StringComparison.Ordinal)
            && string.Equals(_store.SelectedItemDetail?.Item.Id, itemId, StringComparison.Ordinal))
        {
            _store.InvalidatePendingSelection();
            return true;
        }

        if (!CommitPendingDraftIfNeeded())
        {
            return false;
        }

        if (ApplyValidatedStoreSelection(itemId))
        {
            return true;
        }

        _layout.RemoveItemFromNavigation(itemId);
        return false;
    }

    public bool SelectTab(string itemId) => SelectItem(itemId);

    public bool FocusPane(WorkspacePaneFocus pane)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            _layout.ClearTransientFocus();
            return false;
        }
        return _layout.FocusPane(pane);
    }

    public bool NavigateBack() => NavigateHistory(forward: false);

    public bool NavigateForward() => NavigateHistory(forward: true);

    public bool CycleTab(bool forward)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }

        while (_layout.TabTargetId(forward) is { } targetId)
        {
            if (string.Equals(targetId, _layout.SelectedItemId, StringComparison.Ordinal)
                && string.Equals(_store.SelectedItemDetail?.Item.Id, targetId, StringComparison.Ordinal))
            {
                return true;
            }
            if (!CommitPendingDraftIfNeeded())
            {
                return false;
            }
            if (ApplyValidatedStoreSelection(targetId))
            {
                return true;
            }
            _layout.RemoveItemFromNavigation(targetId);
        }

        return false;
    }

    public bool CloseTab(string? itemId = null)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }

        var activeId = _layout.SelectedItemId ?? _store.SelectedItemDetail?.Item.Id;
        var targetId = itemId ?? activeId;
        if (string.IsNullOrWhiteSpace(targetId))
        {
            return false;
        }

        if (string.Equals(targetId, activeId, StringComparison.Ordinal) && !CommitPendingDraftIfNeeded())
        {
            return false;
        }

        return _layout.CloseTab(targetId, ApplyValidatedStoreSelection);
    }

    public bool SplitWindowBelow()
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }
        if (!CommitPendingDraftIfNeeded())
        {
            return false;
        }
        return _layout.SplitWindowBelow();
    }

    public bool SplitWindowRight()
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }
        if (!CommitPendingDraftIfNeeded())
        {
            return false;
        }
        return _layout.SplitWindowRight();
    }

    public bool DeleteOtherWindows()
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }
        if (!CommitPendingDraftIfNeeded())
        {
            return false;
        }
        return _layout.DeleteOtherWindows(ApplyValidatedStoreSelection);
    }

    public bool OtherWindow()
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }
        if (!CommitPendingDraftIfNeeded())
        {
            return false;
        }
        return _layout.OtherWindow(ApplyValidatedStoreSelection);
    }

    public bool FocusSplitPane(int index)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }
        if (_layout.ActiveSplitPaneIndex != index && !CommitPendingDraftIfNeeded())
        {
            return false;
        }
        return _layout.FocusSplitPane(index, ApplyValidatedStoreSelection);
    }

    public bool CloseSplitPane(int index)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }
        if (!CommitPendingDraftIfNeeded())
        {
            return false;
        }
        return _layout.CloseSplitPane(index, ApplyValidatedStoreSelection);
    }

    private bool NavigateHistory(bool forward)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked || _store.IsVaultLockedScreenActive)
        {
            return false;
        }

        var hasHistory = forward ? _layout.CanNavigateForward : _layout.CanNavigateBack;
        if (!hasHistory)
        {
            return false;
        }

        if (!CommitPendingDraftIfNeeded())
        {
            return false;
        }

        return forward
            ? _layout.NavigateForward(ApplyValidatedStoreSelection)
            : _layout.NavigateBack(ApplyValidatedStoreSelection);
    }

    private bool ApplyValidatedStoreSelection(string? itemId)
    {
        if (string.IsNullOrWhiteSpace(itemId))
        {
            _store.SelectItem(null);
            return _store.SelectedItemDetail is null;
        }
        if (!_store.IsItemSelectable(itemId))
        {
            return false;
        }
        _store.SelectItem(itemId);
        return string.Equals(_store.SelectedItemDetail?.Item.Id, itemId, StringComparison.Ordinal);
    }

    public void SelectFolder(string? folderId)
    {
        if (_isAppLocked?.Invoke() == true)
        {
            return;
        }
        _store.SelectFolder(folderId);
    }

    public void SelectTag(string? tagName)
    {
        if (_isAppLocked?.Invoke() == true)
        {
            return;
        }
        _store.SelectTag(tagName);
    }

    public void SelectPinnedFilter()
    {
        if (_isAppLocked?.Invoke() == true)
        {
            return;
        }
        _store.SelectPinnedFilter();
    }

    public void SelectTrashFilter()
    {
        if (_isAppLocked?.Invoke() == true)
        {
            return;
        }
        _store.SelectTrashFilter();
    }

    public FfiItemDetail? RestoreTrashedItem(string id)
    {
        if (_isAppLocked?.Invoke() == true)
        {
            return null;
        }
        return _store.RestoreTrashedItem(id);
    }

    public FfiItemDetail? CreateEmptyItemInActiveScope(string title = "Untitled Note")
    {
        if (_isAppLocked?.Invoke() == true || _store.IsVaultLockedScreenActive)
        {
            return null;
        }
        if (!CommitPendingDraftIfNeeded())
        {
            return null;
        }

        IReadOnlyList<string> tags = string.IsNullOrWhiteSpace(_store.SelectedTagName)
            ? []
            : [_store.SelectedTagName];

        return _store.CreateItem(
            title: title,
            content: string.Empty,
            kind: _store.SelectedKindFilter ?? FfiItemKind.Markdown,
            folderId: _store.SelectedFolderId,
            tagNames: tags,
            pinned: false,
            encrypt: false);
    }

    public bool SubmitQuickCapture(string text, FfiItemKind kind = FfiItemKind.Markdown)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(text))
        {
            return false;
        }
        if (!CommitPendingDraftIfNeeded())
        {
            return false;
        }

        var normalized = text.Replace("\r\n", "\n", StringComparison.Ordinal).Trim();
        var newlineIdx = normalized.IndexOf('\n');
        var title = newlineIdx >= 0 ? normalized[..newlineIdx].Trim() : normalized;
        var body = newlineIdx >= 0 ? normalized[(newlineIdx + 1)..].TrimStart() : normalized;

        if (string.IsNullOrWhiteSpace(title))
        {
            title = "Quick Capture";
        }

        IReadOnlyList<string> tags = string.IsNullOrWhiteSpace(_store.SelectedTagName)
            ? []
            : [_store.SelectedTagName];

        var created = _store.CreateItem(
            title: title,
            content: body,
            kind: kind,
            folderId: _store.SelectedFolderId,
            tagNames: tags,
            pinned: false,
            encrypt: false);

        if (created is not null)
        {
            _layout.CloseQuickCapture();
            return true;
        }
        return false;
    }

    public bool SubmitFindPrompt(bool shiftDown = false)
    {
        if (_isAppLocked?.Invoke() == true || _store.IsAppLocked)
        {
            return false;
        }
        _layout.CloseCommandPalette();
        return _layout.FindReplace.Submit(shiftDown);
    }

    private bool HandleEmacsIsearch(bool forward)
    {
        _layout.CloseCommandPalette();
        _layout.FindReplace.IsBackwardPrompt = false;
        if (_store.IsVaultLockedScreenActive)
        {
            _layout.FindReplace.Close();
            return false;
        }
        if (!_layout.CanUseInEditorFind)
        {
            _layout.FindReplace.Close();
            _layout.NotifySearchFocused();
            _onFocusSearch?.Invoke();
            return true;
        }
        if (!_layout.FindReplace.IsVisible || string.IsNullOrEmpty(_layout.FindReplace.FindText))
        {
            return _layout.FindReplace.Open(includeReplace: false);
        }
        return forward ? _layout.FindReplace.FindNext() : _layout.FindReplace.FindPrevious();
    }

    private bool HandleVimSearchPrompt(VimSearchDirection direction)
    {
        _layout.CloseCommandPalette();
        if (_store.IsVaultLockedScreenActive)
        {
            _layout.FindReplace.Close();
            return false;
        }
        _layout.FindReplace.VimSearchDirection = direction;
        if (_layout.CanUseInEditorFind)
        {
            return _layout.FindReplace.Open(
                includeReplace: false,
                backward: direction == VimSearchDirection.Backward);
        }
        _layout.FindReplace.Close();
        _layout.NotifySearchFocused();
        _onFocusSearch?.Invoke();
        return true;
    }

    private bool HandleVimSearchStep(bool reverse)
    {
        _layout.CloseCommandPalette();
        if (_store.IsVaultLockedScreenActive || !_layout.CanUseInEditorFind)
        {
            return false;
        }
        if (string.IsNullOrEmpty(_layout.FindReplace.FindText))
        {
            var backward = (_layout.FindReplace.VimSearchDirection == VimSearchDirection.Forward) == reverse;
            return _layout.FindReplace.Open(includeReplace: false, backward: backward);
        }
        var moveForward = (_layout.FindReplace.VimSearchDirection == VimSearchDirection.Forward) != reverse;
        return moveForward ? _layout.FindReplace.FindNext() : _layout.FindReplace.FindPrevious();
    }

    private void SyncLayoutFromStore()
    {
        _layout.SelectFolder(_store.SelectedFolderId);
    }
}

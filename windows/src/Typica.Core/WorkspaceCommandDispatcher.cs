using Typica.Core.Ffi;

namespace Typica.Core;

public sealed class WorkspaceCommandDispatcher
{
    private readonly WorkspaceStore _store;
    private readonly WorkspaceLayoutState _layout;
    private readonly Action? _onFocusSearch;

    public WorkspaceCommandDispatcher(
        WorkspaceStore store,
        WorkspaceLayoutState layout,
        Action? onFocusSearch = null)
    {
        _store = store ?? throw new ArgumentNullException(nameof(store));
        _layout = layout ?? throw new ArgumentNullException(nameof(layout));
        _onFocusSearch = onFocusSearch;

        _store.FilterUpdated += SyncLayoutFromStore;
        SyncLayoutFromStore();
    }

    public bool Execute(string commandId)
    {
        if (string.IsNullOrWhiteSpace(commandId))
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
                return true;

            case "nav.toggle_inspector":
                _layout.ToggleInspector();
                return true;

            case "nav.quick_open":
                _layout.OpenCommandPalette();
                return true;

            case "nav.search":
            case "editor.find":
                _onFocusSearch?.Invoke();
                return true;

            case "item.new":
                return CreateEmptyItemInActiveScope() is not null;

            case "item.quick_capture":
                _layout.OpenQuickCapture();
                return true;

            case "item.save":
            case "emacs.save_buffer":
                return _store.SaveDraft();

            case "item.pin_toggle":
                return _store.TogglePinSelectedItem();

            case "item.delete":
                return _store.DeleteSelectedItem();

            case "folder.new":
                _layout.OpenNewFolderDialog();
                return true;

            case "sync.trigger":
                _ = _store.TriggerBackgroundSyncAsync();
                return true;

            case "app.lock_vault":
                _store.LockVault();
                return true;

            default:
                return false;
        }
    }

    public void SelectFolder(string? folderId)
    {
        _store.SelectFolder(folderId);
    }

    public void SelectTag(string? tagName)
    {
        _store.SelectTag(tagName);
    }

    public void SelectPinnedFilter()
    {
        _store.SelectPinnedFilter();
    }

    public FfiItemDetail? CreateEmptyItemInActiveScope(string title = "Untitled Note")
    {
        if (_store.IsVaultLockedScreenActive)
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
        if (_store.IsVaultLockedScreenActive || string.IsNullOrWhiteSpace(text))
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

    private void SyncLayoutFromStore()
    {
        _layout.SelectFolder(_store.SelectedFolderId);
    }
}

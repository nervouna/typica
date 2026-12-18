using System.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Typica.Core;
using Typica.Core.Ffi;

namespace Typica.App;

public sealed partial class OrganizationControl : UserControl
{
    private readonly WorkspaceStore _store;
    private bool _isBinding;
    private bool _detached;
    private string? _selectedFolderId;
    private string? _selectedTagId;

    public OrganizationControl(WorkspaceStore store)
    {
        _store = store ?? throw new ArgumentNullException(nameof(store));
        InitializeComponent();
        _store.PropertyChanged += OnStorePropertyChanged;
        Unloaded += OnControlUnloaded;
        RefreshCollections();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }
        _detached = true;
        _store.PropertyChanged -= OnStorePropertyChanged;
        Unloaded -= OnControlUnloaded;
    }

    private void OnControlUnloaded(object sender, RoutedEventArgs e)
    {
        Detach();
    }

    private void OnStorePropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_detached)
        {
            return;
        }
        if (e.PropertyName is not (nameof(WorkspaceStore.Folders) or nameof(WorkspaceStore.Tags)))
        {
            return;
        }
        if (DispatcherQueue is { } dispatcher && !dispatcher.HasThreadAccess)
        {
            dispatcher.TryEnqueue(RefreshCollections);
            return;
        }
        RefreshCollections();
    }

    private void RefreshCollections()
    {
        if (_detached)
        {
            return;
        }

        _isBinding = true;
        try
        {
            NewFolderParentCombo.Items.Clear();
            NewFolderParentCombo.Items.Add(new ParentFolderChoice(null, "(Root)"));
            foreach (var folder in _store.Folders)
            {
                NewFolderParentCombo.Items.Add(new ParentFolderChoice(folder.Id, folder.Name));
            }
            NewFolderParentCombo.SelectedIndex = 0;

            FoldersListView.Items.Clear();
            FolderRow? selectedFolderRow = null;
            foreach (var folder in _store.Folders)
            {
                var row = new FolderRow(folder);
                FoldersListView.Items.Add(row);
                if (string.Equals(folder.Id, _selectedFolderId, StringComparison.Ordinal))
                {
                    selectedFolderRow = row;
                }
            }
            if (selectedFolderRow is null && FoldersListView.Items.Count > 0 && FoldersListView.Items[0] is FolderRow firstFolder)
            {
                selectedFolderRow = firstFolder;
            }
            FoldersListView.SelectedItem = selectedFolderRow;
            _selectedFolderId = selectedFolderRow?.Folder.Id;
            BindSelectedFolderEditor(selectedFolderRow?.Folder);

            TagsListView.Items.Clear();
            TagRow? selectedTagRow = null;
            foreach (var tag in _store.Tags)
            {
                var row = new TagRow(tag);
                TagsListView.Items.Add(row);
                if (string.Equals(tag.Id, _selectedTagId, StringComparison.Ordinal))
                {
                    selectedTagRow = row;
                }
            }
            if (selectedTagRow is null && TagsListView.Items.Count > 0 && TagsListView.Items[0] is TagRow firstTag)
            {
                selectedTagRow = firstTag;
            }
            TagsListView.SelectedItem = selectedTagRow;
            _selectedTagId = selectedTagRow?.Tag.Id;
            UpdateTagButtons();
        }
        finally
        {
            _isBinding = false;
        }
    }

    private void BindSelectedFolderEditor(FfiFolder? folder)
    {
        var hasFolder = folder is not null;
        EditFolderNameBox.IsEnabled = hasFolder;
        EditFolderParentCombo.IsEnabled = hasFolder;
        EditFolderAiPolicyCombo.IsEnabled = hasFolder;
        EditFolderIconBox.IsEnabled = hasFolder;
        SaveFolderButton.IsEnabled = hasFolder;
        TrashFolderButton.IsEnabled = hasFolder;
        DeleteFolderForeverButton.IsEnabled = hasFolder;

        EditFolderParentCombo.Items.Clear();
        EditFolderParentCombo.Items.Add(new ParentFolderChoice(null, "(Root)"));

        if (folder is null)
        {
            EditFolderNameBox.Text = string.Empty;
            EditFolderIconBox.Text = string.Empty;
            EditFolderParentCombo.SelectedIndex = 0;
            EditFolderAiPolicyCombo.SelectedIndex = 0;
            return;
        }

        EditFolderNameBox.Text = folder.Name;
        EditFolderIconBox.Text = folder.Icon ?? string.Empty;

        var validParents = _store.GetValidParentFolders(folder.Id);
        var parentSelection = 0;
        foreach (var candidate in validParents)
        {
            var choice = new ParentFolderChoice(candidate.Id, candidate.IsVault ? $"{candidate.Name} [Vault]" : candidate.Name);
            EditFolderParentCombo.Items.Add(choice);
            if (string.Equals(candidate.Id, folder.ParentId, StringComparison.Ordinal))
            {
                parentSelection = EditFolderParentCombo.Items.Count - 1;
            }
        }
        EditFolderParentCombo.SelectedIndex = parentSelection;

        EditFolderAiPolicyCombo.SelectedIndex = folder.AiIndexPolicy switch
        {
            FfiFolderAiPolicy.Enabled => 1,
            FfiFolderAiPolicy.Disabled => 2,
            _ => 0
        };
    }

    private void UpdateTagButtons()
    {
        var hasTag = _selectedTagId is not null;
        TrashTagButton.IsEnabled = hasTag;
        DeleteTagForeverButton.IsEnabled = hasTag;
    }

    private void ShowError(string? message)
    {
        if (string.IsNullOrWhiteSpace(message))
        {
            ErrorInfoBar.IsOpen = false;
            return;
        }
        StatusInfoBar.IsOpen = false;
        ErrorInfoBar.Message = message;
        ErrorInfoBar.IsOpen = true;
    }

    private void ShowStatus(string message)
    {
        ErrorInfoBar.IsOpen = false;
        StatusInfoBar.Message = message;
        StatusInfoBar.IsOpen = true;
    }

    private void OnFolderSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isBinding)
        {
            return;
        }
        if (FoldersListView.SelectedItem is FolderRow row)
        {
            _selectedFolderId = row.Folder.Id;
            _isBinding = true;
            try
            {
                BindSelectedFolderEditor(row.Folder);
            }
            finally
            {
                _isBinding = false;
            }
        }
        else
        {
            _selectedFolderId = null;
            BindSelectedFolderEditor(null);
        }
    }

    private void OnTagSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isBinding)
        {
            return;
        }
        _selectedTagId = TagsListView.SelectedItem is TagRow row ? row.Tag.Id : null;
        UpdateTagButtons();
    }

    private void OnCreateFolderClick(object sender, RoutedEventArgs e)
    {
        var name = NewFolderNameBox.Text?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(name))
        {
            ShowError("Folder name cannot be empty.");
            return;
        }
        var parentId = (NewFolderParentCombo.SelectedItem as ParentFolderChoice)?.FolderId;
        var isVault = NewFolderVaultCheck.IsChecked == true;
        var created = _store.CreateFolder(name, parentId, isVault);
        if (created is null)
        {
            ShowError(_store.LastError ?? "Failed to create folder.");
            return;
        }

        NewFolderNameBox.Text = string.Empty;
        NewFolderVaultCheck.IsChecked = false;
        _selectedFolderId = created.Id;
        RefreshCollections();
        ShowStatus($"Created folder '{created.Name}'.");
    }

    private void OnSaveFolderClick(object sender, RoutedEventArgs e)
    {
        if (string.IsNullOrWhiteSpace(_selectedFolderId))
        {
            return;
        }
        var name = EditFolderNameBox.Text?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(name))
        {
            ShowError("Folder name cannot be empty.");
            return;
        }

        var parentId = (EditFolderParentCombo.SelectedItem as ParentFolderChoice)?.FolderId;
        var iconRaw = EditFolderIconBox.Text?.Trim() ?? string.Empty;
        var aiPolicy = EditFolderAiPolicyCombo.SelectedIndex switch
        {
            1 => FfiFolderAiPolicy.Enabled,
            2 => FfiFolderAiPolicy.Disabled,
            _ => FfiFolderAiPolicy.Inherit
        };

        var patch = new FfiFolderPatch(
            Name: name,
            ParentId: parentId,
            ClearParent: parentId is null,
            Icon: string.IsNullOrEmpty(iconRaw) ? null : iconRaw,
            ClearIcon: string.IsNullOrEmpty(iconRaw),
            SortOrder: null,
            AiIndexPolicy: aiPolicy);

        var updated = _store.UpdateFolder(_selectedFolderId, patch);
        if (updated is null)
        {
            ShowError(_store.LastError ?? "Failed to update folder.");
            return;
        }

        _selectedFolderId = updated.Id;
        RefreshCollections();
        ShowStatus($"Updated folder '{updated.Name}'.");
    }

    private void OnTrashFolderClick(object sender, RoutedEventArgs e)
    {
        DeleteSelectedFolder(permanent: false);
    }

    private void OnDeleteFolderForeverClick(object sender, RoutedEventArgs e)
    {
        DeleteSelectedFolder(permanent: true);
    }

    private void DeleteSelectedFolder(bool permanent)
    {
        if (string.IsNullOrWhiteSpace(_selectedFolderId))
        {
            return;
        }
        if (_store.DeleteFolder(_selectedFolderId, permanent))
        {
            _selectedFolderId = null;
            RefreshCollections();
            ShowStatus(permanent ? "Permanently deleted folder." : "Moved folder to Trash.");
        }
        else
        {
            ShowError(_store.LastError ?? "Failed to delete folder.");
        }
    }

    private void OnCreateTagClick(object sender, RoutedEventArgs e)
    {
        var name = NewTagNameBox.Text?.Trim() ?? string.Empty;
        if (string.IsNullOrEmpty(name))
        {
            ShowError("Tag name cannot be empty.");
            return;
        }
        var color = NewTagColorBox.Text?.Trim();
        var created = _store.CreateTag(name, string.IsNullOrWhiteSpace(color) ? null : color);
        if (created is null)
        {
            ShowError(_store.LastError ?? "Failed to create tag.");
            return;
        }

        NewTagNameBox.Text = string.Empty;
        NewTagColorBox.Text = string.Empty;
        _selectedTagId = created.Id;
        RefreshCollections();
        ShowStatus($"Created tag '#{created.Name}'.");
    }

    private void OnTrashTagClick(object sender, RoutedEventArgs e)
    {
        DeleteSelectedTag(permanent: false);
    }

    private void OnDeleteTagForeverClick(object sender, RoutedEventArgs e)
    {
        DeleteSelectedTag(permanent: true);
    }

    private void DeleteSelectedTag(bool permanent)
    {
        if (string.IsNullOrWhiteSpace(_selectedTagId))
        {
            return;
        }
        if (_store.DeleteTag(_selectedTagId, permanent))
        {
            _selectedTagId = null;
            RefreshCollections();
            ShowStatus(permanent ? "Permanently deleted tag." : "Moved tag to Trash.");
        }
        else
        {
            ShowError(_store.LastError ?? "Failed to delete tag.");
        }
    }

    private sealed record ParentFolderChoice(string? FolderId, string Label)
    {
        public override string ToString() => Label;
    }

    private sealed record FolderRow(FfiFolder Folder)
    {
        public override string ToString()
        {
            var vault = Folder.IsVault ? " [Vault]" : string.Empty;
            var ai = Folder.AiIndexPolicy != FfiFolderAiPolicy.Inherit ? $" · AI:{Folder.AiIndexPolicy}" : string.Empty;
            return $"{Folder.Name}{vault}{ai}";
        }
    }

    private sealed record TagRow(FfiTag Tag)
    {
        public override string ToString() => string.IsNullOrWhiteSpace(Tag.Color)
            ? $"#{Tag.Name}"
            : $"#{Tag.Name} ({Tag.Color})";
    }
}

using Microsoft.UI.Xaml.Controls;
using Typica.App.Export;
using Typica.Core;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.Storage.Provider;
using WinRT.Interop;

namespace Typica.App;

public sealed partial class MainWindow
{
    private ItemExportControl? _activeExportControl;
    private ContentDialog? _activeExportDialog;

    public async Task ShowItemExportDialogAsync()
    {
        if (_dialogOpen || _isClosed || IsContentProtected || RootGrid.XamlRoot is null)
        {
            _layout.CloseExportDialog();
            return;
        }

        if (_store.PendingRemoteKeymapOverrides is { } pendingKeymap)
        {
            var commandsText = pendingKeymap.SensitiveCommands.Count == 0
                ? "sensitive commands"
                : string.Join(", ", pendingKeymap.SensitiveCommands);
            _store.SetLastError($"Remote keymap overrides pending approval ({commandsText}) block item.export.");
            RefreshErrorBanner();
            _layout.CloseExportDialog();
            return;
        }

        var detail = _store.SelectedItemDetail;
        if (detail is null || detail.Item.DeletedAt is not null || detail.Item.DecryptionLocked)
        {
            _layout.CloseExportDialog();
            return;
        }

        var isVaultProtected = _store.IsVaultProtectedItem(detail.Item);
        if (isVaultProtected && !_store.IsVaultCurrentlyUnlocked)
        {
            _store.SetLastError("Unlock Privacy Vault before exporting this item.");
            RefreshErrorBanner();
            _layout.CloseExportDialog();
            return;
        }

        WorkspaceExportedItem? selectedExport = null;
        _dialogOpen = true;
        ItemExportControl? control = null;
        try
        {
            control = new ItemExportControl(_store, detail.Item);
            var dialog = new ContentDialog
            {
                Title = "Export Item",
                Content = control,
                PrimaryButtonText = "Export...",
                CloseButtonText = "Cancel",
                DefaultButton = ContentDialogButton.Primary,
                IsPrimaryButtonEnabled = false,
                XamlRoot = RootGrid.XamlRoot
            };

            control.PreparedStateChanged += (_, _) =>
            {
                dialog.IsPrimaryButtonEnabled = !IsContentProtected
                    && !control.IsPreparing
                    && control.PreparedExport is not null;
            };

            _activeExportControl = control;
            _activeExportDialog = dialog;
            var result = await dialog.ShowAsync();
            if (result == ContentDialogResult.Primary
                && !IsContentProtected
                && _store.SelectedItemDetail is { } currentDetail
                && string.Equals(currentDetail.Item.Id, detail.Item.Id, StringComparison.Ordinal))
            {
                selectedExport = control.PreparedExport;
            }
        }
        finally
        {
            control?.Detach();
            _activeExportControl = null;
            _activeExportDialog = null;
            _layout.CloseExportDialog();
            _dialogOpen = false;
        }

        if (selectedExport is not null && !_isClosed && !IsContentProtected)
        {
            await SaveExportedItemWithPickerAsync(selectedExport, isVaultProtected);
        }
    }

    private async Task SaveExportedItemWithPickerAsync(WorkspaceExportedItem exported, bool isVaultProtected)
    {
        if (_isClosed || IsContentProtected || (isVaultProtected && !_store.IsVaultCurrentlyUnlocked))
        {
            return;
        }

        try
        {
            var hwnd = WindowNative.GetWindowHandle(this);
            if (hwnd == IntPtr.Zero)
            {
                return;
            }

            var extension = ResolvePickerExtension(exported.Filename, exported.MimeType, exported.TextPreview is not null);
            var suggestedBaseName = Path.GetFileNameWithoutExtension(exported.Filename);
            if (string.IsNullOrWhiteSpace(suggestedBaseName))
            {
                suggestedBaseName = "export";
            }

            var picker = new FileSavePicker
            {
                SuggestedStartLocation = PickerLocationId.DocumentsLibrary,
                SuggestedFileName = suggestedBaseName,
                DefaultFileExtension = extension
            };
            picker.FileTypeChoices.Add(ResolveFileTypeLabel(extension), new List<string> { extension });
            InitializeWithWindow.Initialize(picker, hwnd);

            var file = await picker.PickSaveFileAsync();
            if (file is null || _isClosed || IsContentProtected || (isVaultProtected && !_store.IsVaultCurrentlyUnlocked))
            {
                return;
            }

            CachedFileManager.DeferUpdates(file);
            await FileIO.WriteBytesAsync(file, exported.Bytes);
            var updateStatus = await CachedFileManager.CompleteUpdatesAsync(file);
            if (updateStatus is not FileUpdateStatus.Complete and not FileUpdateStatus.CompleteAndRenamed)
            {
                throw new IOException($"File save did not complete ({updateStatus}).");
            }

            SyncStatusText.Text = $"Exported {file.Name}";
        }
        catch (Exception ex)
        {
            SyncStatusText.Text = ex.Message;
            _store.SetLastError(ex.Message);
            RefreshErrorBanner();
        }
    }

    private static string ResolvePickerExtension(string filename, string mimeType, bool hasTextPreview)
    {
        var ext = Path.GetExtension(filename)?.Trim();
        if (!string.IsNullOrWhiteSpace(ext) && ext.StartsWith('.') && ext.Length > 1 && !ext.Contains(' ', StringComparison.Ordinal))
        {
            return ext.ToLowerInvariant();
        }

        return (mimeType ?? string.Empty).Trim().ToLowerInvariant() switch
        {
            "text/markdown" => ".md",
            "application/json" => ".json",
            "application/x-ndjson" or "application/jsonl" => ".jsonl",
            "text/plain" => ".txt",
            "text/html" => ".html",
            "application/xml" or "text/xml" => ".xml",
            "image/png" => ".png",
            "image/jpeg" => ".jpg",
            "image/webp" => ".webp",
            "application/pdf" => ".pdf",
            _ => hasTextPreview ? ".txt" : ".bin"
        };
    }

    private static string ResolveFileTypeLabel(string extension) => extension switch
    {
        ".md" => "Markdown Document",
        ".json" => "JSON File",
        ".jsonl" => "JSON Lines",
        ".txt" => "Plain Text",
        ".html" => "HTML Document",
        ".xml" => "XML Document",
        ".png" => "PNG Image",
        ".jpg" or ".jpeg" => "JPEG Image",
        ".webp" => "WebP Image",
        ".pdf" => "PDF Document",
        _ => $"{extension.TrimStart('.').ToUpperInvariant()} File"
    };
}

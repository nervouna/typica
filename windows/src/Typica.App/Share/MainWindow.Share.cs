using Microsoft.UI.Xaml.Controls;
using Typica.App.Share;
using Typica.Core.Share;
using Windows.ApplicationModel.DataTransfer;

namespace Typica.App;

public sealed partial class MainWindow
{
    private PublicShareController? _publicShareController;
    private SecurityCoordinatorShareSessionProvider? _shareSessionProvider;
    private PublicShareControl? _activeShareControl;
    private ContentDialog? _activeShareDialog;

    public PublicShareController EnsurePublicShareController()
    {
        if (_publicShareController is not null)
        {
            return _publicShareController;
        }

        var security = EnsureSecurityCoordinator();
        _shareSessionProvider = new SecurityCoordinatorShareSessionProvider(security);
        _publicShareController = new PublicShareController(
            new PublicShareApiClient(),
            _shareSessionProvider,
            new WinUiShareClipboardWriter(),
            _store,
            _bridge,
            uiDispatcher: DispatchToUiThread);

        Closed += (_, _) =>
        {
            _publicShareController?.Dispose();
            _shareSessionProvider?.Dispose();
        };

        return _publicShareController;
    }

    public async Task ShowPublicShareDialogAsync()
    {
        if (_dialogOpen || _isClosed || IsAppLocked || _store.IsVaultLockedScreenActive || RootGrid.XamlRoot is null)
        {
            _layout.CloseShareDialog();
            return;
        }

        var detail = _store.SelectedItemDetail;
        if (detail is null || detail.Item.DecryptionLocked)
        {
            _layout.CloseShareDialog();
            return;
        }

        var openSecurityAfterClose = false;
        _dialogOpen = true;
        PublicShareControl? control = null;
        try
        {
            var controller = EnsurePublicShareController();
            var folder = string.IsNullOrWhiteSpace(detail.Item.FolderId)
                ? null
                : _store.Folders.FirstOrDefault(f => string.Equals(f.Id, detail.Item.FolderId, StringComparison.Ordinal))
                    ?? _bridge.ListFolders().FirstOrDefault(f => string.Equals(f.Id, detail.Item.FolderId, StringComparison.Ordinal));

            control = new PublicShareControl(controller, detail.Item, folder);
            var dialog = new ContentDialog
            {
                Title = "Public Share Links",
                Content = control,
                CloseButtonText = "Done",
                XamlRoot = RootGrid.XamlRoot
            };

            control.OpenSecurityRequested += (_, _) =>
            {
                openSecurityAfterClose = true;
                TryHideDialog(dialog);
            };

            _activeShareControl = control;
            _activeShareDialog = dialog;
            await dialog.ShowAsync();
        }
        finally
        {
            control?.Detach();
            _activeShareControl = null;
            _activeShareDialog = null;
            _layout.CloseShareDialog();
            _dialogOpen = false;
        }

        if (openSecurityAfterClose && !_isClosed && !IsAppLocked)
        {
            await OpenSecurityCenterAsync();
        }
    }

    private sealed class WinUiShareClipboardWriter : IShareClipboardWriter
    {
        public void CopyText(string value)
        {
            var package = new DataPackage();
            package.SetText(value ?? string.Empty);
            Clipboard.SetContent(package);
        }
    }
}

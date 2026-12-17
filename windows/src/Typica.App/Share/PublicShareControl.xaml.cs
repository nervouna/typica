using System.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Share;

namespace Typica.App.Share;

public sealed partial class PublicShareControl : UserControl
{
    private readonly PublicShareController _controller;
    private readonly FfiItem _item;
    private readonly FfiFolder? _folder;
    private bool _isBinding;
    private bool _detached;

    public PublicShareControl(
        PublicShareController controller,
        FfiItem item,
        FfiFolder? folder = null)
    {
        _controller = controller ?? throw new ArgumentNullException(nameof(controller));
        _item = item ?? throw new ArgumentNullException(nameof(item));
        _folder = folder;

        InitializeComponent();
        PopulateExpiryPresets();

        ItemTitleText.Text = ItemDisplayHelpers.GetDisplayTitle(_item);
        var modeLabel = _item.EncryptionMode == FfiEncryptionMode.E2eeV1 ? "e2ee_v1" : "none";
        ItemMetaText.Text = $"{ItemDisplayHelpers.GetKindLabel(_item.Kind)} · {modeLabel}";

        _controller.PropertyChanged += OnControllerPropertyChanged;
        Loaded += OnControlLoaded;
        Unloaded += OnControlUnloaded;

        RefreshView();
    }

    public event EventHandler? OpenSecurityRequested;

    public void Detach()
    {
        if (_detached)
        {
            return;
        }
        _detached = true;
        _controller.PropertyChanged -= OnControllerPropertyChanged;
        Loaded -= OnControlLoaded;
        Unloaded -= OnControlUnloaded;
    }

    private void PopulateExpiryPresets()
    {
        _isBinding = true;
        try
        {
            ExpiryPresetComboBox.Items.Clear();
            foreach (ShareExpiryPreset preset in Enum.GetValues(typeof(ShareExpiryPreset)))
            {
                ExpiryPresetComboBox.Items.Add(new ExpiryPresetChoice(preset, preset.GetDisplayTitle()));
            }
            ExpiryPresetComboBox.SelectedIndex = 0;
        }
        finally
        {
            _isBinding = false;
        }
    }

    private async void OnControlLoaded(object sender, RoutedEventArgs e)
    {
        await _controller.LoadSharesAsync(_item, _folder);
    }

    private void OnControlUnloaded(object sender, RoutedEventArgs e)
    {
        Detach();
    }

    private void OnControllerPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_detached)
        {
            return;
        }
        if (!DispatcherQueue.HasThreadAccess)
        {
            DispatcherQueue.TryEnqueue(RefreshView);
            return;
        }
        RefreshView();
    }

    private void RefreshView()
    {
        if (_detached)
        {
            return;
        }

        _isBinding = true;
        try
        {
            var isVaultBlocked = _controller.IsVaultBlocked
                || _item.EncryptionMode == FfiEncryptionMode.E2eeV1
                || _folder?.IsVault == true;
            var isSignedIn = _controller.IsSignedIn;

            VaultBlockedCard.Visibility = isVaultBlocked ? Visibility.Visible : Visibility.Collapsed;
            SignInRequiredCard.Visibility = !isVaultBlocked && !isSignedIn ? Visibility.Visible : Visibility.Collapsed;
            ShareManagementPanel.Visibility = !isVaultBlocked && isSignedIn ? Visibility.Visible : Visibility.Collapsed;

            if (!string.IsNullOrWhiteSpace(_controller.ErrorMessage))
            {
                ErrorInfoBar.Message = _controller.ErrorMessage;
                ErrorInfoBar.IsOpen = true;
                RetryLoadButton.Visibility = !isVaultBlocked && isSignedIn ? Visibility.Visible : Visibility.Collapsed;
            }
            else
            {
                ErrorInfoBar.IsOpen = false;
                ErrorInfoBar.Message = string.Empty;
            }

            if (!string.IsNullOrWhiteSpace(_controller.StatusMessage))
            {
                StatusInfoBar.Message = _controller.StatusMessage;
                StatusInfoBar.IsOpen = true;
            }
            else
            {
                StatusInfoBar.IsOpen = false;
                StatusInfoBar.Message = string.Empty;
            }

            if (!string.Equals(CustomSlugTextBox.Text, _controller.CustomSlug, StringComparison.Ordinal))
            {
                CustomSlugTextBox.Text = _controller.CustomSlug;
            }
            if (!string.Equals(SharePasswordBox.Password, _controller.Password, StringComparison.Ordinal))
            {
                SharePasswordBox.Password = _controller.Password;
            }

            for (var i = 0; i < ExpiryPresetComboBox.Items.Count; i++)
            {
                if (ExpiryPresetComboBox.Items[i] is ExpiryPresetChoice choice
                    && choice.Preset == _controller.ExpiryPreset)
                {
                    if (ExpiryPresetComboBox.SelectedIndex != i)
                    {
                        ExpiryPresetComboBox.SelectedIndex = i;
                    }
                    break;
                }
            }

            if (AllowDownloadToggle.IsOn != _controller.AllowDownload)
            {
                AllowDownloadToggle.IsOn = _controller.AllowDownload;
            }

            CreateShareButton.IsEnabled = !_controller.IsSubmitting && isSignedIn && !isVaultBlocked;
            CreateProgressRing.IsActive = _controller.IsSubmitting;
            CreateProgressRing.Visibility = _controller.IsSubmitting ? Visibility.Visible : Visibility.Collapsed;
            RefreshSharesButton.IsEnabled = !_controller.IsLoading && isSignedIn && !isVaultBlocked;

            var shares = _controller.ActiveShares;
            ActiveSharesHeaderText.Text = $"Active Share Links ({shares.Count})";

            var showInitialSpinner = _controller.IsLoading && shares.Count == 0;
            LoadingSharesPanel.Visibility = showInitialSpinner ? Visibility.Visible : Visibility.Collapsed;
            EmptySharesText.Visibility = !showInitialSpinner && shares.Count == 0
                ? Visibility.Visible
                : Visibility.Collapsed;

            RebuildShareRows(shares);
        }
        finally
        {
            _isBinding = false;
        }
    }

    private void RebuildShareRows(IReadOnlyList<PublicShareRecord> shares)
    {
        ActiveSharesListPanel.Children.Clear();
        var secondaryBrush = Application.Current.Resources["TextFillColorSecondaryBrush"] as Brush;
        var borderBrush = Application.Current.Resources["CardStrokeColorDefaultBrush"] as Brush;

        foreach (var share in shares)
        {
            var resolvedUrl = _controller.ResolveShareUrl(share);
            var urlText = new TextBlock
            {
                Text = resolvedUrl,
                FontFamily = new FontFamily("Consolas"),
                FontSize = 12,
                IsTextSelectionEnabled = true,
                TextWrapping = TextWrapping.Wrap
            };

            var expiryText = share.ExpiresAt.HasValue
                ? $"Expires {DateTimeOffset.FromUnixTimeMilliseconds(share.ExpiresAt.Value).LocalDateTime:g}"
                : "No expiry";
            var metaText = new TextBlock
            {
                Text = $"{(share.HasPassword ? "Password protected" : "Open")} · {(share.AllowDownload ? "Download enabled" : "View only")} · {expiryText}",
                FontSize = 11,
                TextWrapping = TextWrapping.Wrap
            };
            if (secondaryBrush is not null)
            {
                metaText.Foreground = secondaryBrush;
            }

            var copyButton = new Button { Content = "Copy Link" };
            copyButton.Click += (_, _) => _controller.CopyShareLink(share);

            var isRevoking = _controller.IsRevokingSlug(share.Slug);
            var revokeButton = new Button
            {
                Content = isRevoking ? "Revoking..." : "Revoke",
                IsEnabled = !isRevoking
            };
            revokeButton.Click += async (_, _) => await _controller.RevokeShareAsync(share.Slug);

            var actionsPanel = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 8
            };
            actionsPanel.Children.Add(copyButton);
            actionsPanel.Children.Add(revokeButton);

            var rowStack = new StackPanel { Spacing = 6 };
            rowStack.Children.Add(urlText);
            rowStack.Children.Add(metaText);
            rowStack.Children.Add(actionsPanel);

            var card = new Border
            {
                Padding = new Thickness(10),
                CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(1),
                Child = rowStack
            };
            if (borderBrush is not null)
            {
                card.BorderBrush = borderBrush;
            }

            ActiveSharesListPanel.Children.Add(card);
        }
    }

    private void OnCustomSlugChanged(object sender, TextChangedEventArgs e)
    {
        if (_isBinding)
        {
            return;
        }
        _controller.CustomSlug = CustomSlugTextBox.Text;
    }

    private void OnPasswordChanged(object sender, RoutedEventArgs e)
    {
        if (_isBinding)
        {
            return;
        }
        _controller.Password = SharePasswordBox.Password;
    }

    private void OnExpirySelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isBinding)
        {
            return;
        }
        if (ExpiryPresetComboBox.SelectedItem is ExpiryPresetChoice choice)
        {
            _controller.ExpiryPreset = choice.Preset;
        }
    }

    private void OnAllowDownloadToggled(object sender, RoutedEventArgs e)
    {
        if (_isBinding)
        {
            return;
        }
        _controller.AllowDownload = AllowDownloadToggle.IsOn;
    }

    private async void OnCreateShareClick(object sender, RoutedEventArgs e)
    {
        await _controller.CreateShareAsync(_item, _folder);
    }

    private async void OnRefreshSharesClick(object sender, RoutedEventArgs e)
    {
        await _controller.LoadSharesAsync(_item, _folder);
    }

    private void OnOpenSecurityClick(object sender, RoutedEventArgs e)
    {
        OpenSecurityRequested?.Invoke(this, EventArgs.Empty);
    }

    private sealed record ExpiryPresetChoice(ShareExpiryPreset Preset, string Label)
    {
        public override string ToString() => Label;
    }
}

using System.ComponentModel;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Typica.Core.Security;

namespace Typica.App.Security;

public sealed partial class SecurityCenterControl : UserControl
{
    private readonly WorkspaceSecurityCoordinator _coordinator;
    private bool _isBinding;
    private bool _isVaultBusy;
    private bool _isAuthBusy;
    private string? _revokingCredentialId;
    private bool _lastObservedSignedIn;
    private string? _lastObservedEndpoint;
    private bool _detached;

    public SecurityCenterControl(WorkspaceSecurityCoordinator coordinator)
    {
        _coordinator = coordinator ?? throw new ArgumentNullException(nameof(coordinator));
        InitializeComponent();
        _lastObservedSignedIn = _coordinator.IsSignedIn;
        _lastObservedEndpoint = _coordinator.EndpointUrl;
        _coordinator.PropertyChanged += OnCoordinatorPropertyChanged;
        Loaded += OnControlLoaded;
        Unloaded += OnControlUnloaded;
        RefreshSummary();
    }

    public event EventHandler? LockWorkspaceRequested;

    public void Detach()
    {
        if (_detached)
        {
            return;
        }
        _detached = true;
        _coordinator.PropertyChanged -= OnCoordinatorPropertyChanged;
        Loaded -= OnControlLoaded;
        Unloaded -= OnControlUnloaded;
    }

    public void ClearSensitiveState()
    {
        ClearSensitiveInputs();
        CreatedTokenSecretBox.Text = string.Empty;
        TokensListView.Items.Clear();
        PasskeysListPanel.Children.Clear();
        LastPasswordRotationText.Text = string.Empty;
        LastPasswordRotationText.Visibility = Visibility.Collapsed;
        IncompleteRotationInfoBar.IsOpen = false;
        IncompleteRotationInfoBar.Message = string.Empty;
        SecurityFeedbackText.Text = string.Empty;
    }

    private void ClearSensitiveInputs()
    {
        PasswordInputBox.Password = string.Empty;
        ClearPasswordRotationInputs();
        ManualPatBox.Password = string.Empty;
        NewPinBox.Password = string.Empty;
        ConfirmPinBox.Password = string.Empty;
        VaultPassphraseBox.Password = string.Empty;
        RecoveryKeyBox.Text = string.Empty;
        RecoveryKeyBase32Box.Text = string.Empty;
        RecoveryKeyBase32Box.Visibility = Visibility.Collapsed;
        AcknowledgeRecoveryKeyButton.Visibility = Visibility.Collapsed;
        RotatedVaultPassphraseBox.Password = string.Empty;
    }

    private void ClearPasswordRotationInputs()
    {
        CurrentPasswordBox.Password = string.Empty;
        NewPasswordBox.Password = string.Empty;
        ConfirmNewPasswordBox.Password = string.Empty;
        RevokeOtherSessionsCheckBox.IsChecked = true;
    }

    private async void OnControlLoaded(object sender, RoutedEventArgs e)
    {
        if (_detached || _coordinator.IsAppLocked || !_coordinator.IsSignedIn)
        {
            return;
        }
        await TryRefreshPasskeysSilentlyAsync();
    }

    private void OnControlUnloaded(object sender, RoutedEventArgs e)
    {
        Detach();
    }

    private void OnCoordinatorPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (_detached)
        {
            return;
        }
        if (DispatcherQueue is { } dispatcher && !dispatcher.HasThreadAccess)
        {
            dispatcher.TryEnqueue(RefreshSummary);
            return;
        }
        RefreshSummary();
    }

    private void RefreshSummary()
    {
        if (_detached)
        {
            return;
        }

        _isBinding = true;
        try
        {
            if (_coordinator.IsAppLocked)
            {
                ClearSensitiveInputs();
                CreatedTokenSecretBox.Text = string.Empty;
                TokensListView.Items.Clear();
                PasskeysListPanel.Children.Clear();
                PasskeysHeaderText.Text = "Enrolled Passkeys";
                EmptyPasskeysText.Text = "Workspace locked.";
                EmptyPasskeysText.Visibility = Visibility.Visible;
                LastPasswordRotationText.Text = string.Empty;
                LastPasswordRotationText.Visibility = Visibility.Collapsed;
                _lastObservedSignedIn = false;
                _lastObservedEndpoint = null;
                EndpointTextBox.Text = string.Empty;
                SessionStatusText.Text = "Workspace locked.";
                LockStatusText.Text = _coordinator.PinConfigured
                    ? $"Local PIN configured. Failed attempts: {_coordinator.PinFailedAttempts}, lockout: {_coordinator.PinLockoutRemainingSeconds}s."
                    : "Local PIN is not configured.";
                VaultStatusText.Text = "Privacy Vault locked.";
                IncompleteRotationInfoBar.IsOpen = false;
                IncompleteRotationInfoBar.Message = string.Empty;
                UpdateAuthActionButtonsEnabled();
                UpdateVaultActionButtonsEnabled();
                return;
            }

            var signedIn = _coordinator.IsSignedIn;
            var endpoint = _coordinator.EndpointUrl;
            var signedOutTransition = _lastObservedSignedIn && !signedIn;
            var endpointChanged = !string.IsNullOrWhiteSpace(_lastObservedEndpoint)
                && !string.Equals(_lastObservedEndpoint, endpoint, StringComparison.OrdinalIgnoreCase);
            if (signedOutTransition || endpointChanged)
            {
                ClearPasswordRotationInputs();
            }
            _lastObservedSignedIn = signedIn;
            _lastObservedEndpoint = endpoint;

            EndpointTextBox.Text = endpoint ?? string.Empty;
            SessionStatusText.Text = signedIn
                ? $"Signed in to {endpoint}"
                : "Not currently signed in.";

            LockStatusText.Text = _coordinator.PinConfigured
                ? $"Local PIN configured. Failed attempts: {_coordinator.PinFailedAttempts}, lockout: {_coordinator.PinLockoutRemainingSeconds}s."
                : "Local PIN is not configured.";

            VaultStatusText.Text = _coordinator.IsVaultUnlocked
                ? $"Privacy Vault unlocked (Key {_coordinator.PrivacyVault.ActiveKeyId})."
                : "Privacy Vault locked or unconfigured.";

            if (_coordinator.HasIncompleteRemoteRotation)
            {
                IncompleteRotationInfoBar.Message = _coordinator.IncompleteRotationWarning
                    ?? "Local and remote vault credentials rotated, but remote rekey push did not finish. Save your new recovery key and run Sync Now.";
                IncompleteRotationInfoBar.IsOpen = true;
            }
            else
            {
                IncompleteRotationInfoBar.IsOpen = false;
                IncompleteRotationInfoBar.Message = string.Empty;
            }

            if (_coordinator.IsVaultUnlocked && _coordinator.PendingRecoverySetup is { } pending)
            {
                if (string.IsNullOrWhiteSpace(RecoveryKeyBox.Text))
                {
                    RecoveryKeyBox.Text = pending.RecoveryKeyMnemonic;
                }
                RecoveryKeyBase32Box.Text = pending.RecoveryKeyBase32;
                RecoveryKeyBase32Box.Visibility = Visibility.Visible;
                AcknowledgeRecoveryKeyButton.Visibility = Visibility.Visible;
            }
            else
            {
                RecoveryKeyBase32Box.Text = string.Empty;
                RecoveryKeyBase32Box.Visibility = Visibility.Collapsed;
                AcknowledgeRecoveryKeyButton.Visibility = Visibility.Collapsed;
            }

            TokensListView.Items.Clear();
            foreach (var tok in _coordinator.Tokens)
            {
                var scopeSummary = string.Join(", ", tok.Scopes);
                TokensListView.Items.Add(new TokenListItem(tok.Id, $"{tok.Name} [{tok.TokenType}] ({scopeSummary})"));
            }

            CreatedTokenSecretBox.Text = _coordinator.LastCreatedRawToken ?? string.Empty;

            var passkeys = signedIn ? _coordinator.Passkeys : [];
            PasskeysHeaderText.Text = $"Enrolled Passkeys ({passkeys.Count})";
            if (passkeys.Count == 0)
            {
                EmptyPasskeysText.Text = signedIn
                    ? "No enrolled passkeys loaded."
                    : "Sign in to load enrolled passkeys.";
                EmptyPasskeysText.Visibility = Visibility.Visible;
            }
            else
            {
                EmptyPasskeysText.Visibility = Visibility.Collapsed;
            }
            RebuildPasskeyRows(passkeys);

            if (signedIn && _coordinator.LastPasswordRotation is { } rotation)
            {
                var sessionWord = rotation.RevokedSessions == 1 ? "session" : "sessions";
                LastPasswordRotationText.Text =
                    $"Last rotated {FormatEpochMilliseconds(rotation.UpdatedAt)} · {rotation.RevokedSessions} other {sessionWord} revoked.";
                LastPasswordRotationText.Visibility = Visibility.Visible;
            }
            else
            {
                LastPasswordRotationText.Text = string.Empty;
                LastPasswordRotationText.Visibility = Visibility.Collapsed;
            }

            UpdateAuthActionButtonsEnabled();
            UpdateVaultActionButtonsEnabled();
        }
        finally
        {
            _isBinding = false;
        }
    }

    private void UpdateAuthActionButtonsEnabled()
    {
        var signedInAndReady = !_coordinator.IsAppLocked && _coordinator.IsSignedIn && !_isAuthBusy;
        RefreshPasskeysButton.IsEnabled = signedInAndReady;
        UpdateOwnerPasswordButton.IsEnabled = signedInAndReady;
    }

    private void RebuildPasskeyRows(IReadOnlyList<PasskeyRecord> passkeys)
    {
        PasskeysListPanel.Children.Clear();
        var secondaryBrush = Application.Current?.Resources["TextFillColorSecondaryBrush"] as Brush;
        var borderBrush = Application.Current?.Resources["CardStrokeColorDefaultBrush"] as Brush;

        foreach (var passkey in passkeys)
        {
            var titleText = new TextBlock
            {
                Text = string.IsNullOrWhiteSpace(passkey.DeviceName) ? passkey.CredentialId : passkey.DeviceName,
                FontWeight = FontWeights.SemiBold,
                TextWrapping = TextWrapping.Wrap
            };
            var lastUsed = passkey.LastUsedAt.HasValue
                ? FormatEpochMilliseconds(passkey.LastUsedAt.Value)
                : "Never";
            var metaText = new TextBlock
            {
                Text = $"Created: {FormatEpochMilliseconds(passkey.CreatedAt)} · Last used: {lastUsed}",
                FontSize = 12,
                TextWrapping = TextWrapping.Wrap
            };
            if (secondaryBrush is not null)
            {
                metaText.Foreground = secondaryBrush;
            }

            var detailsStack = new StackPanel { Spacing = 2 };
            detailsStack.Children.Add(titleText);
            detailsStack.Children.Add(metaText);
            if (passkey.Transports is { Count: > 0 })
            {
                var transportsText = new TextBlock
                {
                    Text = $"Transports: {string.Join(", ", passkey.Transports)}",
                    FontSize = 11,
                    TextWrapping = TextWrapping.Wrap
                };
                if (secondaryBrush is not null)
                {
                    transportsText.Foreground = secondaryBrush;
                }
                detailsStack.Children.Add(transportsText);
            }

            var credId = passkey.CredentialId;
            var isRevoking = string.Equals(_revokingCredentialId, credId, StringComparison.Ordinal);
            var revokeButton = new Button
            {
                Content = isRevoking ? "Revoking..." : "Revoke",
                IsEnabled = !_isAuthBusy && _coordinator.IsSignedIn && !_coordinator.IsAppLocked,
                VerticalAlignment = VerticalAlignment.Center
            };
            revokeButton.Click += async (_, _) => await RevokePasskeyRowAsync(credId);

            var rowGrid = new Grid { ColumnSpacing = 8 };
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            Grid.SetColumn(detailsStack, 0);
            Grid.SetColumn(revokeButton, 1);
            rowGrid.Children.Add(detailsStack);
            rowGrid.Children.Add(revokeButton);

            var card = new Border
            {
                Padding = new Thickness(8),
                CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(1),
                Child = rowGrid
            };
            if (borderBrush is not null)
            {
                card.BorderBrush = borderBrush;
            }
            PasskeysListPanel.Children.Add(card);
        }
    }

    private static string FormatEpochMilliseconds(long epochMs) =>
        $"{DateTimeOffset.FromUnixTimeMilliseconds(epochMs).LocalDateTime:g}";

    private void UpdateVaultActionButtonsEnabled()
    {
        var enabled = !_isVaultBusy;
        UnlockWithRecoveryKeyButton.IsEnabled = enabled;
        RotateVaultPassphraseButton.IsEnabled = enabled;
        RetryRotationSyncButton.IsEnabled = enabled;
        AcknowledgeRecoveryKeyButton.IsEnabled = enabled;
    }

    private bool EnsureUnlockedForAction()
    {
        if (!_coordinator.IsAppLocked)
        {
            return true;
        }

        ClearSensitiveState();
        RefreshSummary();
        SecurityFeedbackText.Text = "Workspace is locked. Unlock Typica before performing security actions.";
        return false;
    }

    private async void OnPasswordLoginClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            var res = await _coordinator.LoginWithPasswordAsync(
                EndpointTextBox.Text,
                UsernameTextBox.Text,
                PasswordInputBox.Password);
            PasswordInputBox.Password = string.Empty;
            RefreshSummary();
            SecurityFeedbackText.Text = $"Signed in as {res.Owner.Username}.";
            await TryRefreshPasskeysSilentlyAsync();
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private async void OnPasskeyLoginClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            var res = await _coordinator.LoginWithPasskeyAsync(EndpointTextBox.Text);
            RefreshSummary();
            SecurityFeedbackText.Text = $"Passkey login succeeded for {res.Owner.Username}.";
            await TryRefreshPasskeysSilentlyAsync();
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private async void OnRegisterPasskeyClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            var res = await _coordinator.RegisterPasskeyAsync("Windows Hello");
            RefreshSummary();
            SecurityFeedbackText.Text = $"Registered passkey credential {res.CredentialId}.";
            await TryRefreshPasskeysSilentlyAsync();
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private async void OnRefreshPasskeysClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction() || _isAuthBusy)
        {
            return;
        }
        _isAuthBusy = true;
        UpdateAuthActionButtonsEnabled();
        try
        {
            await _coordinator.RefreshPasskeysAsync();
            if (_detached || _coordinator.IsAppLocked)
            {
                return;
            }
            RefreshSummary();
            SecurityFeedbackText.Text = $"Loaded {_coordinator.Passkeys.Count} passkey(s).";
        }
        catch (Exception ex)
        {
            if (!_detached && !_coordinator.IsAppLocked)
            {
                SecurityFeedbackText.Text = ex.Message;
            }
        }
        finally
        {
            _isAuthBusy = false;
            if (!_detached)
            {
                UpdateAuthActionButtonsEnabled();
                RefreshSummary();
            }
        }
    }

    private async Task RevokePasskeyRowAsync(string credentialId)
    {
        if (!EnsureUnlockedForAction() || _isAuthBusy)
        {
            return;
        }
        _isAuthBusy = true;
        _revokingCredentialId = credentialId;
        UpdateAuthActionButtonsEnabled();
        RefreshSummary();
        try
        {
            var existingName = _coordinator.Passkeys
                .FirstOrDefault(p => string.Equals(p.CredentialId, credentialId, StringComparison.Ordinal))
                ?.DeviceName;
            await _coordinator.RevokePasskeyAsync(credentialId);
            if (_detached || _coordinator.IsAppLocked)
            {
                return;
            }
            var label = string.IsNullOrWhiteSpace(existingName) ? credentialId : existingName;
            SecurityFeedbackText.Text = $"Revoked passkey {label}.";
        }
        catch (Exception ex)
        {
            if (!_detached && !_coordinator.IsAppLocked)
            {
                SecurityFeedbackText.Text = ex.Message;
            }
        }
        finally
        {
            _isAuthBusy = false;
            _revokingCredentialId = null;
            if (!_detached)
            {
                UpdateAuthActionButtonsEnabled();
                RefreshSummary();
            }
        }
    }

    private async void OnChangePasswordClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction() || _isAuthBusy)
        {
            return;
        }

        var currentPassword = CurrentPasswordBox.Password;
        var newPassword = NewPasswordBox.Password;
        var confirmNewPassword = ConfirmNewPasswordBox.Password;
        var revokeOtherSessions = RevokeOtherSessionsCheckBox.IsChecked ?? true;

        _isAuthBusy = true;
        UpdateAuthActionButtonsEnabled();
        try
        {
            var result = await _coordinator.ChangePasswordAsync(
                currentPassword,
                newPassword,
                confirmNewPassword,
                revokeOtherSessions);
            if (_detached || _coordinator.IsAppLocked)
            {
                return;
            }
            CurrentPasswordBox.Password = string.Empty;
            NewPasswordBox.Password = string.Empty;
            ConfirmNewPasswordBox.Password = string.Empty;
            RefreshSummary();
            var sessionWord = result.RevokedSessions == 1 ? "session" : "sessions";
            SecurityFeedbackText.Text = $"Owner password updated ({result.RevokedSessions} other {sessionWord} revoked).";
        }
        catch (Exception ex)
        {
            if (!_detached && !_coordinator.IsAppLocked)
            {
                SecurityFeedbackText.Text = ex.Message;
            }
        }
        finally
        {
            _isAuthBusy = false;
            if (!_detached)
            {
                UpdateAuthActionButtonsEnabled();
            }
        }
    }

    private async Task TryRefreshPasskeysSilentlyAsync()
    {
        if (_detached || _coordinator.IsAppLocked || !_coordinator.IsSignedIn)
        {
            return;
        }
        try
        {
            await _coordinator.RefreshPasskeysAsync();
            if (!_detached && !_coordinator.IsAppLocked)
            {
                RefreshSummary();
            }
        }
        catch
        {
        }
    }

    private async void OnLogoutClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            await _coordinator.LogoutAsync();
            ClearSensitiveState();
            RefreshSummary();
            SecurityFeedbackText.Text = "Signed out and cleared local bearer credential.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private async void OnConfigureManualPatClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            _coordinator.ConfigureManualPat(EndpointTextBox.Text, ManualPatBox.Password);
            ManualPatBox.Password = string.Empty;
            RefreshSummary();
            SecurityFeedbackText.Text = "Saved endpoint and PAT to secret store.";
            await TryRefreshPasskeysSilentlyAsync();
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private async void OnCreateScopedTokenClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            var tokenType = TokenTypeCombo.SelectedIndex == 0 ? AuthTokenType.Pat : AuthTokenType.Mcp;
            var scopes = CollectSelectedScopes();
            string[]? folderScope = null;
            if (!string.IsNullOrWhiteSpace(FolderScopeBox.Text))
            {
                folderScope = FolderScopeBox.Text
                    .Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
            }

            int? expiresSeconds = double.IsNaN(TokenExpiryHoursBox.Value)
                ? null
                : (int)Math.Max(1, Math.Round(TokenExpiryHoursBox.Value * 3600));

            var created = await _coordinator.CreateScopedTokenAsync(
                TokenNameBox.Text,
                tokenType,
                scopes,
                folderScope,
                expiresSeconds);
            RefreshSummary();
            CreatedTokenSecretBox.Text = _coordinator.IsAppLocked ? string.Empty : created.Token;
            SecurityFeedbackText.Text = $"Created {created.TokenType} token '{created.Name}'.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private async void OnRefreshTokensClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            await _coordinator.RefreshTokensAsync();
            RefreshSummary();
            SecurityFeedbackText.Text = $"Loaded {_coordinator.Tokens.Count} tokens.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private async void OnRevokeSelectedTokenClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        if (TokensListView.SelectedItem is not TokenListItem item)
        {
            SecurityFeedbackText.Text = "Select a token to revoke.";
            return;
        }

        try
        {
            await _coordinator.RevokeTokenAsync(item.Id);
            RefreshSummary();
            SecurityFeedbackText.Text = $"Revoked token {item.Id}.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private void OnSetPinClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            _coordinator.SetLocalPin(NewPinBox.Password, ConfirmPinBox.Password);
            NewPinBox.Password = string.Empty;
            ConfirmPinBox.Password = string.Empty;
            RefreshSummary();
            SecurityFeedbackText.Text = "Local PIN saved.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private void OnLockWorkspaceClick(object sender, RoutedEventArgs e)
    {
        ClearSensitiveState();
        _coordinator.LockWorkspace(LockReason.UserInitiated);
        RefreshSummary();
        SecurityFeedbackText.Text = "Workspace locked.";
        LockWorkspaceRequested?.Invoke(this, EventArgs.Empty);
    }

    private void OnIdleTimeoutChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isBinding || IdleTimeoutCombo.SelectedItem is not ComboBoxItem item || item.Tag is not string raw)
        {
            return;
        }
        if (!EnsureUnlockedForAction())
        {
            return;
        }

        if (int.TryParse(raw, out var minutes))
        {
            try
            {
                _coordinator.ConfigureIdleLockTimeout(minutes > 0 ? TimeSpan.FromMinutes(minutes) : null);
                SecurityFeedbackText.Text = minutes > 0
                    ? $"Idle auto-lock set to {minutes} minute(s)."
                    : "Idle auto-lock disabled.";
            }
            catch (Exception ex)
            {
                SecurityFeedbackText.Text = ex.Message;
            }
        }
    }

    private void OnScreenCaptureToggle(object sender, RoutedEventArgs e)
    {
        if (_isBinding)
        {
            return;
        }
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            _coordinator.SetScreenCaptureExcluded(ScreenCaptureExclusionToggle.IsOn);
            SecurityFeedbackText.Text = ScreenCaptureExclusionToggle.IsOn
                ? "Screen capture exclusion enabled."
                : "Screen capture exclusion disabled.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private void OnSetupVaultClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            var outcome = _coordinator.SetupVault(VaultPassphraseBox.Password);
            VaultPassphraseBox.Password = string.Empty;
            RefreshSummary();
            RecoveryKeyBox.Text = outcome.RecoveryKeyMnemonic;
            RecoveryKeyBase32Box.Text = outcome.RecoveryKeyBase32;
            RecoveryKeyBase32Box.Visibility = Visibility.Visible;
            SecurityFeedbackText.Text = "Privacy Vault configured. Store both the 24-word mnemonic and Base32 recovery key safely.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private void OnUnlockVaultPassphraseClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        var ok = _coordinator.UnlockVaultWithPassphrase(VaultPassphraseBox.Password);
        VaultPassphraseBox.Password = string.Empty;
        RefreshSummary();
        SecurityFeedbackText.Text = ok ? "Privacy Vault unlocked." : "Invalid vault passphrase.";
    }

    private async void OnProtectVaultBiometricClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            await _coordinator.SaveProtectedVaultPassphraseAsync(VaultPassphraseBox.Password);
            VaultPassphraseBox.Password = string.Empty;
            SecurityFeedbackText.Text = "Saved vault unlock secret protected by Windows Hello.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private void OnLockVaultClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        ClearSensitiveInputs();
        _coordinator.LockVault();
        RefreshSummary();
        SecurityFeedbackText.Text = "Privacy Vault locked and dirty encrypted drafts sealed.";
    }

    private void OnUnlockVaultRecoveryClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            var ok = _coordinator.UnlockVaultWithRecoveryKey(RecoveryKeyBox.Text.Trim());
            if (ok)
            {
                RecoveryKeyBox.Text = string.Empty;
                RecoveryKeyBase32Box.Text = string.Empty;
                RecoveryKeyBase32Box.Visibility = Visibility.Collapsed;
                AcknowledgeRecoveryKeyButton.Visibility = Visibility.Collapsed;
            }
            RefreshSummary();
            SecurityFeedbackText.Text = ok
                ? "Privacy Vault unlocked via recovery key."
                : "Invalid recovery key (expected 24-word BIP-39 mnemonic or Base32 key).";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
        }
    }

    private void OnAcknowledgeRecoveryKeyClick(object sender, RoutedEventArgs e)
    {
        _coordinator.AcknowledgeRecoveryKeySaved();
        RecoveryKeyBox.Text = string.Empty;
        RecoveryKeyBase32Box.Text = string.Empty;
        RecoveryKeyBase32Box.Visibility = Visibility.Collapsed;
        AcknowledgeRecoveryKeyButton.Visibility = Visibility.Collapsed;
        RefreshSummary();
        SecurityFeedbackText.Text = _coordinator.HasIncompleteRemoteRotation
            ? "Recovery key acknowledged. Run Sync Now to push queued rekeyed items."
            : "Recovery key cleared from view.";
    }

    private async void OnRetryVaultRotationSyncClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction() || _isVaultBusy)
        {
            return;
        }

        _isVaultBusy = true;
        UpdateVaultActionButtonsEnabled();
        try
        {
            var report = await _coordinator.SyncIncompleteVaultRotationAsync();
            if (_detached)
            {
                return;
            }
            RefreshSummary();
            SecurityFeedbackText.Text = report.OutboxPending == 0
                ? $"Remote vault rotation sync complete ({report.PushedAcked} mutation(s) pushed)."
                : $"Sync finished with {report.OutboxPending} change(s) still queued.";
        }
        catch (Exception ex)
        {
            if (!_detached && !_coordinator.IsAppLocked)
            {
                RefreshSummary();
                SecurityFeedbackText.Text = ex.Message;
            }
        }
        finally
        {
            _isVaultBusy = false;
            if (!_detached)
            {
                UpdateVaultActionButtonsEnabled();
            }
        }
    }

    private async void OnRotateVaultPassphraseClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction() || _isVaultBusy)
        {
            return;
        }

        var recoveryKey = RecoveryKeyBox.Text;
        var newPassphrase = RotatedVaultPassphraseBox.Password;
        _isVaultBusy = true;
        UpdateVaultActionButtonsEnabled();
        SecurityFeedbackText.Text = "Recovering and rekeying Privacy Vault...";

        try
        {
            var rotated = await _coordinator.RecoverVaultWithRemoteSyncAsync(recoveryKey, newPassphrase);
            if (_detached)
            {
                return;
            }

            RotatedVaultPassphraseBox.Password = string.Empty;
            RefreshSummary();

            if (_coordinator.IsAppLocked || !_coordinator.IsVaultUnlocked)
            {
                RecoveryKeyBox.Text = string.Empty;
                RecoveryKeyBase32Box.Text = string.Empty;
                RecoveryKeyBase32Box.Visibility = Visibility.Collapsed;
                AcknowledgeRecoveryKeyButton.Visibility = Visibility.Collapsed;
                SecurityFeedbackText.Text = _coordinator.IsAppLocked
                    ? "Workspace locked mid-rotation. Unlock Typica and the Privacy Vault to view and save your new recovery key."
                    : "Privacy Vault locked mid-rotation. Unlock the Privacy Vault to view and save your new recovery key.";
                return;
            }

            RecoveryKeyBox.Text = rotated.RecoveryKeyMnemonic;
            RecoveryKeyBase32Box.Text = rotated.RecoveryKeyBase32;
            RecoveryKeyBase32Box.Visibility = Visibility.Visible;
            AcknowledgeRecoveryKeyButton.Visibility = Visibility.Visible;

            if (rotated.IncompleteRemoteRotation)
            {
                SecurityFeedbackText.Text = _coordinator.IncompleteRotationWarning
                    ?? "Vault credentials rotated locally and remotely, but rekey push is incomplete. Save your new recovery key and click Sync Now.";
            }
            else if (rotated.SyncedRemote)
            {
                SecurityFeedbackText.Text =
                    $"Vault recovered, rekeyed ({rotated.KeyId}, {rotated.RekeyedItems} item(s), {rotated.RekeyedRevisionsCount} revision(s)), and synced remotely. Save both recovery keys safely.";
            }
            else
            {
                SecurityFeedbackText.Text =
                    $"Vault recovered and rekeyed locally ({rotated.KeyId}). Save both recovery keys safely.";
            }
        }
        catch (Exception ex)
        {
            if (!_detached && !_coordinator.IsAppLocked)
            {
                SecurityFeedbackText.Text = ex.Message;
            }
        }
        finally
        {
            _isVaultBusy = false;
            if (!_detached)
            {
                UpdateVaultActionButtonsEnabled();
            }
        }
    }

    private List<AuthTokenScope> CollectSelectedScopes()
    {
        var scopes = new List<AuthTokenScope>();
        if (ScopeItemsReadCheck.IsChecked == true)
        {
            scopes.Add(AuthTokenScope.ItemsRead);
        }
        if (ScopeItemsWriteCheck.IsChecked == true)
        {
            scopes.Add(AuthTokenScope.ItemsWrite);
        }
        if (ScopeSearchCheck.IsChecked == true)
        {
            scopes.Add(AuthTokenScope.Search);
        }
        if (ScopeAiReadCheck.IsChecked == true)
        {
            scopes.Add(AuthTokenScope.AiRead);
        }
        if (ScopeOwnerCheck.IsChecked == true)
        {
            scopes.Add(AuthTokenScope.Owner);
        }
        return scopes;
    }

    private sealed record TokenListItem(string Id, string Display)
    {
        public override string ToString() => Display;
    }
}

using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Typica.Core.Security;

namespace Typica.App.Security;

public sealed partial class SecurityCenterControl : UserControl
{
    private readonly WorkspaceSecurityCoordinator _coordinator;
    private bool _isBinding;

    public SecurityCenterControl(WorkspaceSecurityCoordinator coordinator)
    {
        _coordinator = coordinator ?? throw new ArgumentNullException(nameof(coordinator));
        InitializeComponent();
        RefreshSummary();
    }

    public event EventHandler? LockWorkspaceRequested;

    public void ClearSensitiveState()
    {
        ClearSensitiveInputs();
        CreatedTokenSecretBox.Text = string.Empty;
        TokensListView.Items.Clear();
        SecurityFeedbackText.Text = string.Empty;
    }

    private void ClearSensitiveInputs()
    {
        PasswordInputBox.Password = string.Empty;
        ManualPatBox.Password = string.Empty;
        NewPinBox.Password = string.Empty;
        ConfirmPinBox.Password = string.Empty;
        VaultPassphraseBox.Password = string.Empty;
        RecoveryKeyBox.Text = string.Empty;
        RotatedVaultPassphraseBox.Password = string.Empty;
    }

    private void RefreshSummary()
    {
        _isBinding = true;
        try
        {
            if (_coordinator.IsAppLocked)
            {
                ClearSensitiveInputs();
                CreatedTokenSecretBox.Text = string.Empty;
                TokensListView.Items.Clear();
                EndpointTextBox.Text = string.Empty;
                SessionStatusText.Text = "Workspace locked.";
                LockStatusText.Text = _coordinator.PinConfigured
                    ? $"Local PIN configured. Failed attempts: {_coordinator.PinFailedAttempts}, lockout: {_coordinator.PinLockoutRemainingSeconds}s."
                    : "Local PIN is not configured.";
                VaultStatusText.Text = "Privacy Vault locked.";
                return;
            }

            EndpointTextBox.Text = _coordinator.EndpointUrl ?? string.Empty;
            SessionStatusText.Text = _coordinator.IsSignedIn
                ? $"Signed in to {_coordinator.EndpointUrl}"
                : "Not currently signed in.";

            LockStatusText.Text = _coordinator.PinConfigured
                ? $"Local PIN configured. Failed attempts: {_coordinator.PinFailedAttempts}, lockout: {_coordinator.PinLockoutRemainingSeconds}s."
                : "Local PIN is not configured.";

            VaultStatusText.Text = _coordinator.IsVaultUnlocked
                ? $"Privacy Vault unlocked (Key {_coordinator.PrivacyVault.ActiveKeyId})."
                : "Privacy Vault locked or unconfigured.";

            TokensListView.Items.Clear();
            foreach (var tok in _coordinator.Tokens)
            {
                var scopeSummary = string.Join(", ", tok.Scopes);
                TokensListView.Items.Add(new TokenListItem(tok.Id, $"{tok.Name} [{tok.TokenType}] ({scopeSummary})"));
            }

            CreatedTokenSecretBox.Text = _coordinator.LastCreatedRawToken ?? string.Empty;
        }
        finally
        {
            _isBinding = false;
        }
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
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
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

    private void OnConfigureManualPatClick(object sender, RoutedEventArgs e)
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
            RecoveryKeyBox.Text = outcome.RecoveryKeyMnemonic;
            RefreshSummary();
            SecurityFeedbackText.Text = "Privacy Vault configured. Store the 24-word recovery key safely.";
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
        var ok = _coordinator.UnlockVaultWithRecoveryKey(RecoveryKeyBox.Text);
        RecoveryKeyBox.Text = string.Empty;
        RefreshSummary();
        SecurityFeedbackText.Text = ok ? "Privacy Vault unlocked via recovery key." : "Invalid recovery key.";
    }

    private void OnRotateVaultPassphraseClick(object sender, RoutedEventArgs e)
    {
        if (!EnsureUnlockedForAction())
        {
            return;
        }
        try
        {
            var rotated = _coordinator.RecoverAndRotateVaultPassphrase(
                RecoveryKeyBox.Text,
                RotatedVaultPassphraseBox.Password);
            RotatedVaultPassphraseBox.Password = string.Empty;
            RecoveryKeyBox.Text = rotated.RecoveryKeyMnemonic;
            RefreshSummary();
            SecurityFeedbackText.Text = $"Vault recovered and rekeyed cleanly to {rotated.KeyId}.";
        }
        catch (Exception ex)
        {
            SecurityFeedbackText.Text = ex.Message;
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

using System.ComponentModel;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;

namespace Typica.App.Theme;

public sealed partial class KeymapStudioControl : UserControl
{
    private readonly WorkspaceStore _store;
    private bool _isBinding;
    private bool _detached;
    private bool _draftDirty;

    public KeymapStudioControl(WorkspaceStore store)
    {
        _store = store ?? throw new ArgumentNullException(nameof(store));
        InitializeComponent();
        _store.PropertyChanged += OnStorePropertyChanged;
        Unloaded += OnControlUnloaded;
        BindFromStore(resetDraft: true);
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
        if (e.PropertyName is not (nameof(WorkspaceStore.KeymapMode)
            or nameof(WorkspaceStore.KeymapOverridesJson)
            or nameof(WorkspaceStore.KeymapModeEntry)
            or nameof(WorkspaceStore.KeymapOverridesEntry)
            or nameof(WorkspaceStore.PendingRemoteKeymapOverrides)
            or nameof(WorkspaceStore.IsActiveKeymapOverridesLocallyApproved)
            or nameof(WorkspaceStore.KeymapConfigIsCachedFallback)
            or nameof(WorkspaceStore.IsLoadingKeymapConfig)
            or nameof(WorkspaceStore.IsSavingKeymapConfig)
            or nameof(WorkspaceStore.KeymapConfigStatusMessage)
            or nameof(WorkspaceStore.KeymapConfigError)
            or nameof(WorkspaceStore.KeymapConfigConflict)
            or nameof(WorkspaceStore.IsVaultLockedScreenActive)
            or nameof(WorkspaceStore.IsSyncConfigured)))
        {
            return;
        }

        if (DispatcherQueue is { } dispatcher && !dispatcher.HasThreadAccess)
        {
            dispatcher.TryEnqueue(() => BindFromStore(resetDraft: false));
            return;
        }
        BindFromStore(resetDraft: false);
    }

    private void BindFromStore(bool resetDraft)
    {
        if (_detached)
        {
            return;
        }

        _isBinding = true;
        try
        {
            KeymapModeComboBox.SelectedIndex = _store.KeymapMode switch
            {
                FfiKeymapMode.Vim => 1,
                FfiKeymapMode.Emacs => 2,
                _ => 0
            };

            if (resetDraft || !_draftDirty)
            {
                KeymapOverridesTextBox.Text = FormatOverridesForEditor(_store.KeymapOverridesJson);
                _draftDirty = false;
            }

            var modeRev = _store.KeymapModeEntry is { } mEntry ? $"rev {mEntry.Revision}" : "default";
            var overridesRev = _store.KeymapOverridesEntry is { } oEntry ? $"rev {oEntry.Revision}" : "none";
            var sourceLabel = _store.KeymapConfigIsCachedFallback
                ? "Cached (Offline)"
                : _store.IsSyncConfigured
                    ? "Synced"
                    : "Local";
            KeymapMetaText.Text = $"keymap.mode: {modeRev} | keymap.overrides: {overridesRev} | {sourceLabel}";

            var busy = _store.IsLoadingKeymapConfig || _store.IsSavingKeymapConfig;
            var pending = _store.PendingRemoteKeymapOverrides;
            if (pending is not null && !_store.IsVaultLockedScreenActive)
            {
                PendingRemoteApprovalTitleText.Text = $"Pending Remote Keymap Overrides (rev {pending.Revision})";
                PendingRemoteSensitiveCommandsText.Text = pending.SensitiveCommands.Count > 0
                    ? $"Sensitive commands: {string.Join(", ", pending.SensitiveCommands)}"
                    : "Sensitive commands detected.";
                PendingRemoteSensitiveCommandsText.Visibility = Visibility.Visible;
                PendingRemoteApprovalPanel.Visibility = Visibility.Visible;
            }
            else
            {
                PendingRemoteApprovalPanel.Visibility = Visibility.Collapsed;
            }

            KeymapModeComboBox.IsEnabled = !busy;
            SaveKeymapModeButton.IsEnabled = !busy;
            FetchRemoteButton.IsEnabled = !busy;
            SaveOverridesButton.IsEnabled = !busy;
            ApprovePendingRemoteButton.IsEnabled = !busy && pending is not null && !_store.IsVaultLockedScreenActive;
            RejectPendingRemoteButton.IsEnabled = !busy && pending is not null && !_store.IsVaultLockedScreenActive;

            UpdateBanner();
            ValidateDraft(showValidStatus: true);
        }
        finally
        {
            _isBinding = false;
        }
    }

    private void UpdateBanner()
    {
        if (_store.KeymapConfigConflict is { } conflict)
        {
            KeymapStatusInfoBar.Severity = InfoBarSeverity.Warning;
            KeymapStatusInfoBar.Title = $"Config revision conflict ({conflict.Key})";
            KeymapStatusInfoBar.Message =
                $"Local base rev {conflict.LocalBaseRevision?.ToString() ?? "none"} vs server rev {conflict.ServerRevision?.ToString() ?? "unknown"}. {conflict.Message}";
            ReloadRemoteConflictButton.Visibility = Visibility.Visible;
            KeymapStatusInfoBar.IsOpen = true;
            return;
        }

        ReloadRemoteConflictButton.Visibility = Visibility.Collapsed;

        if (!string.IsNullOrWhiteSpace(_store.KeymapConfigError))
        {
            KeymapStatusInfoBar.Severity = InfoBarSeverity.Error;
            KeymapStatusInfoBar.Title = "Keymap config error";
            KeymapStatusInfoBar.Message = _store.KeymapConfigError;
            KeymapStatusInfoBar.IsOpen = true;
            return;
        }

        if (_store.IsLoadingKeymapConfig || _store.IsSavingKeymapConfig)
        {
            KeymapStatusInfoBar.Severity = InfoBarSeverity.Informational;
            KeymapStatusInfoBar.Title = _store.IsSavingKeymapConfig ? "Saving keymap config..." : "Syncing keymap config...";
            KeymapStatusInfoBar.Message = string.Empty;
            KeymapStatusInfoBar.IsOpen = true;
            return;
        }

        if (_store.PendingRemoteKeymapOverrides is { } pendingRemote)
        {
            KeymapStatusInfoBar.Severity = InfoBarSeverity.Warning;
            KeymapStatusInfoBar.Title = "Pending remote keymap approval";
            KeymapStatusInfoBar.Message =
                $"Remote keymap.overrides (rev {pendingRemote.Revision}) binds sensitive commands and is held pending local approval.";
            KeymapStatusInfoBar.IsOpen = true;
            return;
        }

        if (!string.IsNullOrWhiteSpace(_store.KeymapConfigStatusMessage))
        {
            KeymapStatusInfoBar.Severity = _store.KeymapConfigIsCachedFallback
                ? InfoBarSeverity.Warning
                : InfoBarSeverity.Success;
            KeymapStatusInfoBar.Title = _store.KeymapConfigIsCachedFallback ? "Offline fallback" : "Keymap config";
            KeymapStatusInfoBar.Message = _store.KeymapConfigStatusMessage;
            KeymapStatusInfoBar.IsOpen = true;
            return;
        }

        KeymapStatusInfoBar.IsOpen = false;
    }

    private bool ValidateDraft(bool showValidStatus)
    {
        var raw = KeymapOverridesTextBox.Text?.Trim() ?? string.Empty;
        var candidate = string.IsNullOrEmpty(raw) ? "{\"version\":1}" : raw;
        try
        {
            TypicaWorkspaceBridge.ValidateKeymapOverridesJson(candidate);
            if (showValidStatus)
            {
                OverridesValidationText.Text = "Valid keymap.overrides JSON.";
            }
            return true;
        }
        catch (Exception ex)
        {
            OverridesValidationText.Text = ex.Message;
            return false;
        }
    }

    private FfiKeymapMode SelectedModeFromCombo() => KeymapModeComboBox.SelectedIndex switch
    {
        1 => FfiKeymapMode.Vim,
        2 => FfiKeymapMode.Emacs,
        _ => FfiKeymapMode.Default
    };

    private async void OnSaveKeymapModeClick(object sender, RoutedEventArgs e)
    {
        if (_detached)
        {
            return;
        }
        await _store.SaveKeymapModeAsync(SelectedModeFromCombo());
        if (!_detached)
        {
            BindFromStore(resetDraft: false);
        }
    }

    private async void OnFetchRemoteClick(object sender, RoutedEventArgs e)
    {
        if (_detached)
        {
            return;
        }
        _draftDirty = false;
        await _store.RefreshKeymapConfigAsync();
        if (!_detached)
        {
            BindFromStore(resetDraft: true);
        }
    }

    private void OnOverridesTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_isBinding || _detached)
        {
            return;
        }
        _draftDirty = true;
        ValidateDraft(showValidStatus: true);
    }

    private void OnValidateOverridesClick(object sender, RoutedEventArgs e)
    {
        ValidateDraft(showValidStatus: true);
    }

    private void OnResetTemplateClick(object sender, RoutedEventArgs e)
    {
        _isBinding = true;
        try
        {
            KeymapOverridesTextBox.Text = TypicaKeymapController.DefaultOverridesJson;
            _draftDirty = true;
            ValidateDraft(showValidStatus: true);
        }
        finally
        {
            _isBinding = false;
        }
    }

    private async void OnSaveOverridesClick(object sender, RoutedEventArgs e)
    {
        if (_detached || !ValidateDraft(showValidStatus: true))
        {
            return;
        }

        var saved = await _store.SaveKeymapOverridesAsync(KeymapOverridesTextBox.Text);
        if (!_detached)
        {
            if (saved is not null)
            {
                _draftDirty = false;
                BindFromStore(resetDraft: true);
            }
            else
            {
                BindFromStore(resetDraft: false);
            }
        }
    }

    private void OnApprovePendingRemoteClick(object sender, RoutedEventArgs e)
    {
        if (_detached || _store.IsVaultLockedScreenActive)
        {
            return;
        }
        var approved = _store.ApprovePendingRemoteKeymapOverrides();
        if (!_detached)
        {
            if (approved is not null)
            {
                _draftDirty = false;
                BindFromStore(resetDraft: true);
            }
            else
            {
                BindFromStore(resetDraft: false);
            }
        }
    }

    private void OnRejectPendingRemoteClick(object sender, RoutedEventArgs e)
    {
        if (_detached || _store.IsVaultLockedScreenActive)
        {
            return;
        }
        _ = _store.RejectPendingRemoteKeymapOverrides();
        if (!_detached)
        {
            BindFromStore(resetDraft: false);
        }
    }

    private static string FormatOverridesForEditor(string? rawJson)
    {
        if (string.IsNullOrWhiteSpace(rawJson))
        {
            return TypicaKeymapController.DefaultOverridesJson;
        }

        var trimmed = rawJson.Trim();
        try
        {
            using var doc = JsonDocument.Parse(trimmed);
            return JsonSerializer.Serialize(doc.RootElement, new JsonSerializerOptions { WriteIndented = true });
        }
        catch (JsonException)
        {
            return trimmed;
        }
    }
}

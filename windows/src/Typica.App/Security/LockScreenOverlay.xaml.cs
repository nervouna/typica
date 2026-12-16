using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Typica.Core.Security;
using Windows.System;

namespace Typica.App.Security;

public sealed partial class LockScreenOverlay : UserControl
{
    public LockScreenOverlay()
    {
        InitializeComponent();
    }

    public event EventHandler<string>? PinUnlockRequested;
    public event EventHandler? WindowsHelloUnlockRequested;

    public void UpdateState(
        bool isLocked,
        LockReason? reason,
        int failedAttempts,
        int lockoutRemainingSeconds,
        string? statusMessage = null)
    {
        Visibility = isLocked ? Visibility.Visible : Visibility.Collapsed;
        if (!isLocked)
        {
            PinPasswordBox.Password = string.Empty;
            CooldownTextBlock.Visibility = Visibility.Collapsed;
            StatusTextBlock.Visibility = Visibility.Collapsed;
            UnlockWithPinButton.IsEnabled = true;
            return;
        }

        ReasonTextBlock.Text = reason switch
        {
            LockReason.ColdStartPinRequired => "Workspace startup is gated until PIN or Windows Hello verification completes.",
            LockReason.IdleTimeout => "Locked automatically after inactivity.",
            LockReason.WindowMinimizedOrHidden => "Locked while the window was hidden.",
            _ => "Enter your local PIN or verify with Windows Hello to unlock."
        };

        if (lockoutRemainingSeconds > 0)
        {
            CooldownTextBlock.Text = $"Too many failed PIN attempts ({failedAttempts}). Wait {lockoutRemainingSeconds}s.";
            CooldownTextBlock.Visibility = Visibility.Visible;
            UnlockWithPinButton.IsEnabled = false;
        }
        else
        {
            CooldownTextBlock.Visibility = Visibility.Collapsed;
            UnlockWithPinButton.IsEnabled = true;
        }

        if (!string.IsNullOrWhiteSpace(statusMessage))
        {
            StatusTextBlock.Text = statusMessage;
            StatusTextBlock.Visibility = Visibility.Visible;
        }
        else if (failedAttempts > 0 && lockoutRemainingSeconds == 0)
        {
            StatusTextBlock.Text = $"Incorrect PIN attempts: {failedAttempts}.";
            StatusTextBlock.Visibility = Visibility.Visible;
        }
        else
        {
            StatusTextBlock.Visibility = Visibility.Collapsed;
        }
    }

    public void FocusPinInput()
    {
        PinPasswordBox.Focus(FocusState.Programmatic);
    }

    private void OnUnlockWithPinClick(object sender, RoutedEventArgs e)
    {
        SubmitPin();
    }

    private void OnUnlockWithHelloClick(object sender, RoutedEventArgs e)
    {
        WindowsHelloUnlockRequested?.Invoke(this, EventArgs.Empty);
    }

    private void OnPinBoxKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter && UnlockWithPinButton.IsEnabled)
        {
            e.Handled = true;
            SubmitPin();
        }
    }

    private void SubmitPin()
    {
        var pin = PinPasswordBox.Password;
        PinPasswordBox.Password = string.Empty;
        PinUnlockRequested?.Invoke(this, pin);
    }
}

using Typica.Core.Security;
using Windows.Security.Credentials.UI;

namespace Typica.App.Security;

public sealed class WindowsHelloProvider : IWindowsHelloProvider
{
    private readonly Func<IntPtr> _windowHandleProvider;

    public WindowsHelloProvider(Func<IntPtr>? windowHandleProvider = null)
    {
        _windowHandleProvider = windowHandleProvider ?? (() => IntPtr.Zero);
    }

    public async Task<WindowsHelloAvailability> CheckAvailabilityAsync(CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        try
        {
            var availability = await UserConsentVerifier.CheckAvailabilityAsync();
            return availability switch
            {
                UserConsentVerifierAvailability.Available => WindowsHelloAvailability.Available,
                UserConsentVerifierAvailability.DeviceNotPresent => WindowsHelloAvailability.DeviceNotPresent,
                UserConsentVerifierAvailability.NotConfiguredForUser => WindowsHelloAvailability.NotConfiguredForUser,
                UserConsentVerifierAvailability.DisabledByPolicy => WindowsHelloAvailability.DisabledByPolicy,
                _ => WindowsHelloAvailability.NotSupported
            };
        }
        catch
        {
            return WindowsHelloAvailability.NotSupported;
        }
    }

    public async Task<WindowsHelloVerificationStatus> RequestVerificationAsync(
        string promptMessage,
        CancellationToken cancellationToken = default)
    {
        cancellationToken.ThrowIfCancellationRequested();
        var message = string.IsNullOrWhiteSpace(promptMessage)
            ? "Verify your identity to unlock Typica."
            : promptMessage;

        try
        {
            var hwnd = _windowHandleProvider();
            var result = hwnd != IntPtr.Zero
                ? await UserConsentVerifierInterop.RequestVerificationForWindowAsync(hwnd, message)
                : await UserConsentVerifier.RequestVerificationAsync(message);

            return result switch
            {
                UserConsentVerificationResult.Verified => WindowsHelloVerificationStatus.Verified,
                UserConsentVerificationResult.Canceled => WindowsHelloVerificationStatus.Canceled,
                UserConsentVerificationResult.DeviceNotPresent => WindowsHelloVerificationStatus.DeviceNotPresent,
                UserConsentVerificationResult.NotConfiguredForUser => WindowsHelloVerificationStatus.NotConfiguredForUser,
                UserConsentVerificationResult.DisabledByPolicy => WindowsHelloVerificationStatus.DisabledByPolicy,
                UserConsentVerificationResult.RetriesExhausted => WindowsHelloVerificationStatus.RetriesExhausted,
                UserConsentVerificationResult.DeviceBusy => WindowsHelloVerificationStatus.DeviceBusy,
                _ => WindowsHelloVerificationStatus.UnknownError
            };
        }
        catch
        {
            return WindowsHelloVerificationStatus.UnknownError;
        }
    }
}

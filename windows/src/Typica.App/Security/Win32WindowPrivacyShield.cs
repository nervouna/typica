using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;
using Typica.Core.Security;

namespace Typica.App.Security;

public sealed class Win32WindowPrivacyShield : IWindowPrivacyShield
{
    private const uint WdaNone = 0x00000000;
    private const uint WdaMonitor = 0x00000001;
    private const uint WdaExcludeFromCapture = 0x00000011;
    private const int DwmwaCloak = 13;

    private readonly Func<IntPtr> _hwndProvider;
    private readonly UIElement? _protectedContent;
    private readonly UIElement? _lockOverlay;
    private bool _screenCaptureExcludedByUser;
    private bool _isLocked;

    public Win32WindowPrivacyShield(
        Func<IntPtr> hwndProvider,
        UIElement? protectedContent = null,
        UIElement? lockOverlay = null)
    {
        _hwndProvider = hwndProvider ?? throw new ArgumentNullException(nameof(hwndProvider));
        _protectedContent = protectedContent;
        _lockOverlay = lockOverlay;
    }

    public bool IsScreenCaptureExcluded => _isLocked || _screenCaptureExcludedByUser;

    public void ApplyLockedShield()
    {
        _isLocked = true;
        ApplyDisplayAffinity(excluded: true);
        if (_protectedContent is not null)
        {
            _protectedContent.Visibility = Visibility.Collapsed;
        }
        if (_lockOverlay is not null)
        {
            _lockOverlay.Visibility = Visibility.Visible;
        }
    }

    public void ClearLockedShield()
    {
        _isLocked = false;
        SetWindowCloaked(false);
        if (_lockOverlay is not null)
        {
            _lockOverlay.Visibility = Visibility.Collapsed;
        }
        if (_protectedContent is not null)
        {
            _protectedContent.Visibility = Visibility.Visible;
        }
        ApplyDisplayAffinity(_screenCaptureExcludedByUser);
    }

    public void SetScreenCaptureExcluded(bool excluded)
    {
        _screenCaptureExcludedByUser = excluded;
        ApplyDisplayAffinity(_isLocked || excluded);
    }

    public void SetWindowCloaked(bool cloaked)
    {
        if (!OperatingSystem.IsWindows())
        {
            return;
        }
        var hwnd = _hwndProvider();
        if (hwnd == IntPtr.Zero)
        {
            return;
        }

        var value = cloaked ? 1 : 0;
        _ = DwmSetWindowAttribute(hwnd, DwmwaCloak, ref value, sizeof(int));
    }

    private void ApplyDisplayAffinity(bool excluded)
    {
        if (!OperatingSystem.IsWindows())
        {
            return;
        }
        var hwnd = _hwndProvider();
        if (hwnd == IntPtr.Zero)
        {
            return;
        }

        if (!excluded)
        {
            _ = SetWindowDisplayAffinity(hwnd, WdaNone);
            return;
        }

        if (!SetWindowDisplayAffinity(hwnd, WdaExcludeFromCapture))
        {
            _ = SetWindowDisplayAffinity(hwnd, WdaMonitor);
        }
    }

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetWindowDisplayAffinity(IntPtr hWnd, uint dwAffinity);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int dwAttribute, ref int pvAttribute, int cbAttribute);
}

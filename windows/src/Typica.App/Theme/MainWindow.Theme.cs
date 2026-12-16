using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Typica.App.Theme;
using Typica.Core.Ffi;
using Typica.Core.Theme;

namespace Typica.App;

public sealed partial class MainWindow
{
    private ThemeStudioService? _themeStudioService;
    private ContentDialog? _activeThemeStudioDialog;

    public ThemeStudioService EnsureThemeStudioService()
    {
        if (_themeStudioService is null)
        {
            _themeStudioService = new ThemeStudioService(_bridge, _store);
            _themeStudioService.ActiveThemeChanged += (_, resolved) =>
            {
                DispatchToUiThread(() => ApplyResolvedThemeToWindow(resolved));
            };
        }
        return _themeStudioService;
    }

    public FfiResolvedTheme InitializeThemeSupport()
    {
        var service = EnsureThemeStudioService();
        var active = service.LoadConfiguredActiveTheme();
        ApplyResolvedThemeToWindow(active);
        return active;
    }

    public void ApplyResolvedThemeToWindow(FfiResolvedTheme theme)
    {
        if (_isClosed)
        {
            return;
        }
        WinUiThemeResourceManager.ApplyToWindow(this, RootGrid, theme);
        ContentTextBox.FontSize = theme.Typography.FontSize;
        ContentTextBox.FontFamily = new FontFamily(
            CustomThemeDraft.ResolveWindowsFontFamilyName(theme.Typography.ProseFont, "Segoe UI Variable Text"));
        TitleTextBox.FontFamily = new FontFamily(
            CustomThemeDraft.ResolveWindowsFontFamilyName(theme.Typography.UiFont, "Segoe UI Variable Text"));
    }

    public async Task OpenThemeStudioAsync()
    {
        if (_dialogOpen || _isClosed || IsAppLocked || RootGrid.XamlRoot is null)
        {
            return;
        }

        _dialogOpen = true;
        try
        {
            var service = EnsureThemeStudioService();
            var control = new ThemeStudioControl(service);
            control.ThemeApplied += (_, resolved) => ApplyResolvedThemeToWindow(resolved);

            var dialog = new ContentDialog
            {
                Title = "Theme Studio",
                Content = control,
                CloseButtonText = "Done",
                XamlRoot = RootGrid.XamlRoot
            };

            _activeThemeStudioDialog = dialog;
            await dialog.ShowAsync();
        }
        finally
        {
            _activeThemeStudioDialog = null;
            _dialogOpen = false;
        }
    }
}

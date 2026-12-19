using System.ComponentModel;
using System.Runtime.CompilerServices;

namespace Typica.Core;

public enum WorkspaceBreakpoint
{
    Narrow,
    Medium,
    Wide
}

public sealed class WorkspaceLayoutState : INotifyPropertyChanged
{
    public const double NarrowMaxWidth = 640.0;
    public const double WideMinWidth = 1024.0;

    private double _windowWidth;
    private bool _isSidebarVisible;
    private bool _isInspectorVisible;
    private bool _isCommandPaletteOpen;
    private string _commandPaletteQuery = string.Empty;
    private bool _isQuickCaptureOpen;
    private bool _isNewFolderDialogOpen;
    private bool _isShareDialogOpen;
    private bool _isExportDialogOpen;
    private bool _isGraphDialogOpen;
    private bool _isOrganizationDialogOpen;
    private bool _isKeymapStudioDialogOpen;
    private string? _selectedFolderId;

    public WorkspaceLayoutState(double initialWidth = 1280.0)
    {
        _windowWidth = initialWidth;
        var bp = ComputeBreakpoint(initialWidth);
        _isSidebarVisible = bp != WorkspaceBreakpoint.Narrow;
        _isInspectorVisible = bp == WorkspaceBreakpoint.Wide;
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public double WindowWidth => _windowWidth;

    public WorkspaceBreakpoint Breakpoint => ComputeBreakpoint(_windowWidth);

    public bool IsSidebarVisible
    {
        get => _isSidebarVisible;
        set => SetField(ref _isSidebarVisible, value);
    }

    public bool IsInspectorVisible
    {
        get => _isInspectorVisible;
        set => SetField(ref _isInspectorVisible, value);
    }

    public bool IsCommandPaletteOpen
    {
        get => _isCommandPaletteOpen;
        set => SetField(ref _isCommandPaletteOpen, value);
    }

    public string CommandPaletteQuery
    {
        get => _commandPaletteQuery;
        set => SetField(ref _commandPaletteQuery, value);
    }

    public bool IsQuickCaptureOpen
    {
        get => _isQuickCaptureOpen;
        set => SetField(ref _isQuickCaptureOpen, value);
    }

    public bool IsNewFolderDialogOpen
    {
        get => _isNewFolderDialogOpen;
        set => SetField(ref _isNewFolderDialogOpen, value);
    }

    public bool IsShareDialogOpen
    {
        get => _isShareDialogOpen;
        set => SetField(ref _isShareDialogOpen, value);
    }

    public bool IsExportDialogOpen
    {
        get => _isExportDialogOpen;
        set => SetField(ref _isExportDialogOpen, value);
    }

    public bool IsGraphDialogOpen
    {
        get => _isGraphDialogOpen;
        set => SetField(ref _isGraphDialogOpen, value);
    }

    public bool IsOrganizationDialogOpen
    {
        get => _isOrganizationDialogOpen;
        set => SetField(ref _isOrganizationDialogOpen, value);
    }

    public bool IsKeymapStudioDialogOpen
    {
        get => _isKeymapStudioDialogOpen;
        set => SetField(ref _isKeymapStudioDialogOpen, value);
    }

    public string? SelectedFolderId
    {
        get => _selectedFolderId;
        private set => SetField(ref _selectedFolderId, value);
    }

    public static WorkspaceBreakpoint ComputeBreakpoint(double width)
    {
        if (width < NarrowMaxWidth)
        {
            return WorkspaceBreakpoint.Narrow;
        }
        if (width < WideMinWidth)
        {
            return WorkspaceBreakpoint.Medium;
        }
        return WorkspaceBreakpoint.Wide;
    }

    public void UpdateWindowWidth(double width)
    {
        var previous = Breakpoint;
        if (!SetField(ref _windowWidth, width, nameof(WindowWidth)))
        {
            return;
        }
        var next = Breakpoint;
        if (previous != next)
        {
            OnPropertyChanged(nameof(Breakpoint));
            IsSidebarVisible = next != WorkspaceBreakpoint.Narrow;
            if (next == WorkspaceBreakpoint.Narrow)
            {
                IsInspectorVisible = false;
            }
        }
    }

    public void ToggleSidebar()
    {
        IsSidebarVisible = !IsSidebarVisible;
    }

    public void ToggleInspector()
    {
        IsInspectorVisible = !IsInspectorVisible;
    }

    public void OpenCommandPalette(string initialQuery = "")
    {
        CommandPaletteQuery = initialQuery;
        IsCommandPaletteOpen = true;
    }

    public void CloseCommandPalette()
    {
        IsCommandPaletteOpen = false;
        CommandPaletteQuery = string.Empty;
    }

    public void OpenQuickCapture()
    {
        IsQuickCaptureOpen = true;
    }

    public void CloseQuickCapture()
    {
        IsQuickCaptureOpen = false;
    }

    public void OpenNewFolderDialog()
    {
        IsNewFolderDialogOpen = true;
    }

    public void CloseNewFolderDialog()
    {
        IsNewFolderDialogOpen = false;
    }

    public void OpenShareDialog()
    {
        IsShareDialogOpen = true;
    }

    public void CloseShareDialog()
    {
        IsShareDialogOpen = false;
    }

    public void OpenExportDialog()
    {
        IsExportDialogOpen = true;
    }

    public void CloseExportDialog()
    {
        IsExportDialogOpen = false;
    }

    public void OpenGraphDialog()
    {
        IsGraphDialogOpen = true;
    }

    public void CloseGraphDialog()
    {
        IsGraphDialogOpen = false;
    }

    public void OpenOrganizationDialog()
    {
        IsOrganizationDialogOpen = true;
    }

    public void CloseOrganizationDialog()
    {
        IsOrganizationDialogOpen = false;
    }

    public void OpenKeymapStudioDialog()
    {
        IsKeymapStudioDialogOpen = true;
    }

    public void CloseKeymapStudioDialog()
    {
        IsKeymapStudioDialogOpen = false;
    }

    public void SelectFolder(string? folderId)
    {
        SelectedFolderId = folderId;
    }

    private bool SetField<T>(ref T field, T value, [CallerMemberName] string? propertyName = null)
    {
        if (EqualityComparer<T>.Default.Equals(field, value))
        {
            return false;
        }
        field = value;
        OnPropertyChanged(propertyName);
        return true;
    }

    private void OnPropertyChanged([CallerMemberName] string? propertyName = null)
    {
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));
    }
}

using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Typica.Core.Editor;
using Typica.Core.Ffi;

namespace Typica.App.Editor;

public sealed class MarkdownEditorControl : UserControl, IDisposable
{
    private readonly RichEditBox _editorBox;
    private readonly TextBlock _modeBadge;
    private readonly TextBlock _imeBadge;
    private readonly ToggleSwitch _livePreviewToggle;
    private readonly ComboBox _keymapCombo;
    private TsfRichEditBoxCoordinator? _coordinator;
    private bool _isSyncingKeymap;

    public MarkdownEditorControl()
    {
        _modeBadge = new TextBlock { Text = "Default", VerticalAlignment = VerticalAlignment.Center };
        _imeBadge = new TextBlock { Text = "IME Idle", VerticalAlignment = VerticalAlignment.Center };
        _livePreviewToggle = new ToggleSwitch { Header = "Live Preview", IsOn = true };
        _keymapCombo = new ComboBox { MinWidth = 120 };
        _keymapCombo.Items.Add("Default");
        _keymapCombo.Items.Add("Vim");
        _keymapCombo.Items.Add("Emacs");
        _keymapCombo.SelectedIndex = 0;

        _editorBox = new RichEditBox
        {
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap
        };

        _livePreviewToggle.Toggled += (_, _) =>
        {
            if (_coordinator is not null)
            {
                _coordinator.LivePreviewEnabled = _livePreviewToggle.IsOn;
            }
        };

        _keymapCombo.SelectionChanged += (_, _) =>
        {
            if (_coordinator is null || _isSyncingKeymap)
            {
                return;
            }
            var mode = _keymapCombo.SelectedIndex switch
            {
                1 => FfiKeymapMode.Vim,
                2 => FfiKeymapMode.Emacs,
                _ => FfiKeymapMode.Default
            };
            _coordinator.SetKeymapMode(mode);
            RefreshBadges();
        };

        var toolbar = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            Padding = new Thickness(8, 4, 8, 4)
        };
        toolbar.Children.Add(_keymapCombo);
        toolbar.Children.Add(_livePreviewToggle);
        toolbar.Children.Add(_modeBadge);
        toolbar.Children.Add(_imeBadge);

        var root = new Grid { RowSpacing = 8 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        Grid.SetRow(toolbar, 0);
        Grid.SetRow(_editorBox, 1);
        root.Children.Add(toolbar);
        root.Children.Add(_editorBox);

        Content = root;
    }

    public RichEditBox EditorBox => _editorBox;

    public string CurrentText => _coordinator?.CurrentText ?? string.Empty;

    public bool HasActivePreedit => _coordinator?.HasActivePreedit == true;

    public void Attach(
        FfiResolvedTheme theme,
        FfiKeymapMode keymapMode,
        Action<string>? onWorkspaceCommand = null,
        Action<string>? onTextCommitted = null,
        Func<IntPtr>? hwndProvider = null,
        string? keymapOverridesJson = null,
        bool keymapOverridesLocallyApproved = true)
    {
        _coordinator?.Dispose();
        _coordinator = new TsfRichEditBoxCoordinator(
            _editorBox,
            theme,
            keymapMode,
            onWorkspaceCommand,
            onTextCommitted,
            hwndProvider,
            keymapOverridesJson,
            keymapOverridesLocallyApproved);
        _coordinator.StateChanged += RefreshBadges;
        _isSyncingKeymap = true;
        try
        {
            _keymapCombo.SelectedIndex = keymapMode switch
            {
                FfiKeymapMode.Vim => 1,
                FfiKeymapMode.Emacs => 2,
                _ => 0
            };
        }
        finally
        {
            _isSyncingKeymap = false;
        }
        RefreshBadges();
    }

    public void UpdateKeymapConfig(FfiKeymapMode keymapMode, string? keymapOverridesJson, bool locallyApproved = false)
    {
        _isSyncingKeymap = true;
        try
        {
            _keymapCombo.SelectedIndex = keymapMode switch
            {
                FfiKeymapMode.Vim => 1,
                FfiKeymapMode.Emacs => 2,
                _ => 0
            };
            _coordinator?.SetKeymapConfig(keymapMode, keymapOverridesJson, locallyApproved);
        }
        finally
        {
            _isSyncingKeymap = false;
        }
        RefreshBadges();
    }

    public void SetText(string text) => _coordinator?.SetDocumentText(text);

    public void UpdateTheme(FfiResolvedTheme theme) => _coordinator?.SetTheme(theme);

    private void RefreshBadges()
    {
        if (_coordinator is null)
        {
            return;
        }
        _modeBadge.Text = _coordinator.Keymap.Mode == FfiKeymapMode.Vim
            ? $"Vim: {_coordinator.Keymap.VimMode}"
            : _coordinator.Keymap.Mode.ToString();
        _imeBadge.Text = _coordinator.Keymap.Ime.HasActivePreedit
            ? $"IME Preedit ({_coordinator.Keymap.Ime.Preedit.Text})"
            : "IME Idle";
    }

    public void Dispose() => _coordinator?.Dispose();
}

public sealed class EditorRegistry
{
    private readonly Dictionary<FfiItemKind, Func<Control>> _factories = new();

    public EditorRegistry()
    {
        Register(FfiItemKind.Markdown, () => new MarkdownEditorControl());
        Register(FfiItemKind.Plaintext, () => new TextBox
        {
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap
        });
    }

    public void Register(FfiItemKind kind, Func<Control> factory)
    {
        _factories[kind] = factory ?? throw new ArgumentNullException(nameof(factory));
    }

    public bool TryCreateEditor(FfiItemKind kind, out Control? control)
    {
        if (_factories.TryGetValue(kind, out var factory))
        {
            control = factory();
            return true;
        }
        control = null;
        return false;
    }

    public IReadOnlyCollection<FfiItemKind> RegisteredKinds => _factories.Keys;
}

using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Typica.Core;
using Typica.Core.Ffi;

namespace Typica.App.Export;

public sealed partial class ItemExportControl : UserControl
{
    private const int MaxPreviewChars = 32_768;

    private readonly WorkspaceStore _store;
    private readonly FfiItem _item;
    private CancellationTokenSource? _prepareCts;
    private ulong _prepareGeneration;
    private WorkspaceExportFormat _selectedFormat = WorkspaceExportFormat.Markdown;
    private WorkspaceExportedItem? _preparedExport;
    private bool _isPreparing;
    private bool _isBinding;
    private bool _detached;

    public ItemExportControl(WorkspaceStore store, FfiItem item)
    {
        _store = store ?? throw new ArgumentNullException(nameof(store));
        _item = item ?? throw new ArgumentNullException(nameof(item));

        InitializeComponent();
        PopulateFormatOptions();

        ItemTitleText.Text = ItemDisplayHelpers.GetDisplayTitle(_item);
        var modeLabel = _item.EncryptionMode == FfiEncryptionMode.E2eeV1 ? "e2ee_v1" : "none";
        ItemMetaText.Text = $"{ItemDisplayHelpers.GetKindLabel(_item.Kind)} · {modeLabel}";

        Loaded += OnControlLoaded;
        Unloaded += OnControlUnloaded;
    }

    public event EventHandler? PreparedStateChanged;

    public WorkspaceExportFormat SelectedFormat => _selectedFormat;

    public WorkspaceExportedItem? PreparedExport => _preparedExport;

    public bool IsPreparing => _isPreparing;

    public void Detach()
    {
        if (_detached)
        {
            return;
        }
        _detached = true;
        Loaded -= OnControlLoaded;
        Unloaded -= OnControlUnloaded;
        CancelPendingPreparation();
    }

    private void PopulateFormatOptions()
    {
        _isBinding = true;
        try
        {
            FormatComboBox.Items.Clear();
            foreach (WorkspaceExportFormat format in Enum.GetValues(typeof(WorkspaceExportFormat)))
            {
                FormatComboBox.Items.Add(new FormatChoice(format, format.GetDisplayTitle()));
            }
            FormatComboBox.SelectedIndex = 0;
            _selectedFormat = WorkspaceExportFormat.Markdown;
        }
        finally
        {
            _isBinding = false;
        }
    }

    private async void OnControlLoaded(object sender, RoutedEventArgs e)
    {
        await PreparePreviewAsync();
    }

    private void OnControlUnloaded(object sender, RoutedEventArgs e)
    {
        Detach();
    }

    private async void OnFormatSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_isBinding || _detached)
        {
            return;
        }
        if (FormatComboBox.SelectedItem is FormatChoice choice)
        {
            _selectedFormat = choice.Format;
            await PreparePreviewAsync();
        }
    }

    private async Task PreparePreviewAsync()
    {
        if (_detached)
        {
            return;
        }

        CancelPendingPreparation();
        var cts = new CancellationTokenSource();
        _prepareCts = cts;
        var token = cts.Token;
        var generation = ++_prepareGeneration;
        var targetFormat = _selectedFormat;

        _preparedExport = null;
        _isPreparing = true;
        ErrorInfoBar.IsOpen = false;
        ErrorInfoBar.Message = string.Empty;
        PreparingProgressRing.IsActive = true;
        PreparingProgressRing.Visibility = Visibility.Visible;
        ExportMetaText.Text = $"Preparing {targetFormat.GetDisplayTitle()} export...";
        PreviewTextBox.Text = string.Empty;
        PreviewTextBox.Visibility = Visibility.Visible;
        PreviewTruncatedText.Visibility = Visibility.Collapsed;
        BinaryPreviewCard.Visibility = Visibility.Collapsed;
        PreparedStateChanged?.Invoke(this, EventArgs.Empty);

        try
        {
            var exported = await _store.ExportItemAsync(_item.Id, targetFormat, token);
            if (_detached || token.IsCancellationRequested || generation != _prepareGeneration)
            {
                return;
            }

            _preparedExport = exported;
            ExportMetaText.Text = $"{exported.Filename} · {exported.MimeType} · {FormatByteCount(exported.Bytes.Length)}";

            if (exported.TextPreview is { } preview)
            {
                var truncated = preview.Length > MaxPreviewChars;
                PreviewTextBox.Text = truncated ? preview[..MaxPreviewChars] : preview;
                PreviewTextBox.Visibility = Visibility.Visible;
                PreviewTruncatedText.Visibility = truncated ? Visibility.Visible : Visibility.Collapsed;
                BinaryPreviewCard.Visibility = Visibility.Collapsed;
            }
            else
            {
                PreviewTextBox.Text = string.Empty;
                PreviewTextBox.Visibility = Visibility.Collapsed;
                PreviewTruncatedText.Visibility = Visibility.Collapsed;
                BinaryPreviewText.Text = $"Binary payload ({exported.MimeType}, {FormatByteCount(exported.Bytes.Length)}) ready to save.";
                BinaryPreviewCard.Visibility = Visibility.Visible;
            }
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            if (_detached || generation != _prepareGeneration)
            {
                return;
            }

            _preparedExport = null;
            ErrorInfoBar.Message = ex.Message;
            ErrorInfoBar.IsOpen = true;
            ExportMetaText.Text = "Export unavailable.";
            PreviewTextBox.Text = string.Empty;
            PreviewTextBox.Visibility = Visibility.Collapsed;
            PreviewTruncatedText.Visibility = Visibility.Collapsed;
            BinaryPreviewCard.Visibility = Visibility.Collapsed;
        }
        finally
        {
            if (ReferenceEquals(_prepareCts, cts))
            {
                _prepareCts = null;
            }
            cts.Dispose();

            if (!_detached && generation == _prepareGeneration)
            {
                _isPreparing = false;
                PreparingProgressRing.IsActive = false;
                PreparingProgressRing.Visibility = Visibility.Collapsed;
                PreparedStateChanged?.Invoke(this, EventArgs.Empty);
            }
        }
    }

    private void CancelPendingPreparation()
    {
        if (_prepareCts is null)
        {
            return;
        }
        try
        {
            _prepareCts.Cancel();
        }
        catch (ObjectDisposedException)
        {
        }
    }

    private static string FormatByteCount(int count)
    {
        if (count < 1024)
        {
            return $"{count} B";
        }
        if (count < 1024 * 1024)
        {
            return $"{count / 1024.0:F1} KB";
        }
        return $"{count / (1024.0 * 1024.0):F2} MB";
    }

    private sealed record FormatChoice(WorkspaceExportFormat Format, string Label)
    {
        public override string ToString() => Label;
    }
}

using System.Runtime.InteropServices.WindowsRuntime;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Viewers;
using Windows.Media.Core;
using Windows.Storage.Streams;

namespace Typica.App.Viewers;

internal static class WinUiImageHelper
{
    public static async Task<BitmapImage?> DecodeBytesAsync(byte[] bytes)
    {
        if (bytes.Length == 0)
        {
            return null;
        }
        try
        {
            using var stream = new InMemoryRandomAccessStream();
            await stream.WriteAsync(bytes.AsBuffer());
            stream.Seek(0);
            var bmp = new BitmapImage();
            await bmp.SetSourceAsync(stream);
            return bmp;
        }
        catch
        {
            return null;
        }
    }
}

public sealed class ImageViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly ImageViewerModel _model = new();
    private readonly Image _image = new();
    private readonly ScrollViewer _scroll = new()
    {
        HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
        VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        ZoomMode = ZoomMode.Enabled
    };
    private readonly TextBlock _statusText = new() { Visibility = Visibility.Collapsed, TextWrapping = TextWrapping.Wrap };
    private readonly Button _downloadFullButton = new() { Content = "Download Full Image", Visibility = Visibility.Collapsed };
    private readonly TextBox _captionBox = new() { PlaceholderText = "Caption" };
    private readonly TextBox _altBox = new() { PlaceholderText = "Alt text" };
    private readonly TextBox _ocrBox = new() { PlaceholderText = "OCR text", AcceptsReturn = true, Height = 80 };
    private Action<string>? _onDraftChanged;
    private FfiItemDetail? _boundDetail;
    private TypicaWorkspaceBridge? _boundBridge;
    private CancellationTokenSource? _bindCts;
    private bool _syncing;
    private bool _pdfWebViewReady;
    private Uri? _expectedPdfUri;

    public ImageViewerControl()
    {
        _scroll.Content = _image;

        var zoomInBtn = new Button { Content = "+" };
        zoomInBtn.Click += (_, _) => { _model.ZoomIn(); ApplyZoom(); };
        var zoomOutBtn = new Button { Content = "-" };
        zoomOutBtn.Click += (_, _) => { _model.ZoomOut(); ApplyZoom(); };
        var resetBtn = new Button { Content = "100%" };
        resetBtn.Click += (_, _) => { _model.ResetZoom(); ApplyZoom(); };

        _downloadFullButton.Click += OnDownloadFullClick;

        void OnMetaChanged(object s, TextChangedEventArgs e)
        {
            if (_syncing)
            {
                return;
            }
            _model.Caption = _captionBox.Text;
            _model.AltText = _altBox.Text;
            _model.OcrText = _ocrBox.Text;
            _onDraftChanged?.Invoke(_model.SerializedContentInline());
        }

        _captionBox.TextChanged += OnMetaChanged;
        _altBox.TextChanged += OnMetaChanged;
        _ocrBox.TextChanged += OnMetaChanged;

        var toolbar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        toolbar.Children.Add(zoomOutBtn);
        toolbar.Children.Add(resetBtn);
        toolbar.Children.Add(zoomInBtn);
        toolbar.Children.Add(_downloadFullButton);

        var metaPanel = new StackPanel { Spacing = 6 };
        metaPanel.Children.Add(_statusText);
        metaPanel.Children.Add(_captionBox);
        metaPanel.Children.Add(_altBox);
        metaPanel.Children.Add(_ocrBox);

        var root = new Grid { RowSpacing = 8 };
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        Grid.SetRow(toolbar, 0);
        Grid.SetRow(_scroll, 1);
        Grid.SetRow(metaPanel, 2);
        root.Children.Add(toolbar);
        root.Children.Add(_scroll);
        root.Children.Add(metaPanel);
        Content = root;
    }

    public async void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _bindCts?.Cancel();
        _bindCts?.Dispose();
        var cts = new CancellationTokenSource();
        _bindCts = cts;
        var token = cts.Token;

        _boundDetail = detail;
        _boundBridge = bridge;
        _onDraftChanged = onDraftChanged;

        var isProtected = detail.Item.EncryptionMode == FfiEncryptionMode.E2eeV1 || detail.Item.DecryptionLocked;
        byte[]? bytes = null;
        if (!isProtected && !string.IsNullOrWhiteSpace(detail.Item.BlobSha256))
        {
            bytes = bridge.GetCachedBlob(detail.Item.BlobSha256);
        }

        _syncing = true;
        try
        {
            _model.Load(detail.Item, bytes, draftContent);
            _captionBox.Text = _model.Caption;
            _altBox.Text = _model.AltText;
            _ocrBox.Text = _model.OcrText;
            ApplyZoom();
            UpdateActionBar();
        }
        finally
        {
            _syncing = false;
        }

        await RefreshImageVisualAsync();
        if (token.IsCancellationRequested)
        {
            return;
        }

        if (!isProtected && _model.ImageBytes is null && !string.IsNullOrWhiteSpace(detail.Item.BlobSha256))
        {
            await _model.LoadThumbnailAsync(detail.Item, bridge, token);
            if (!token.IsCancellationRequested)
            {
                await RefreshImageVisualAsync();
                UpdateActionBar();
            }
        }
    }

    private async void OnDownloadFullClick(object sender, RoutedEventArgs e)
    {
        if (_boundDetail is null || _boundBridge is null)
        {
            return;
        }
        var token = _bindCts?.Token ?? CancellationToken.None;
        _downloadFullButton.IsEnabled = false;
        try
        {
            await _model.FetchFullImageAsync(_boundDetail.Item, _boundBridge, pinned: false, token);
            if (!token.IsCancellationRequested)
            {
                await RefreshImageVisualAsync();
                UpdateActionBar();
            }
        }
        finally
        {
            UpdateActionBar();
        }
    }

    private async Task RefreshImageVisualAsync()
    {
        if (_model.ImageBytes is { Length: > 0 } fullBytes)
        {
            _image.Source = await WinUiImageHelper.DecodeBytesAsync(fullBytes);
            return;
        }
        if (_model.ThumbnailBytes is { Length: > 0 } thumbBytes)
        {
            _image.Source = await WinUiImageHelper.DecodeBytesAsync(thumbBytes);
            return;
        }
        if (_model.SourceUrl is { } uri)
        {
            _image.Source = new BitmapImage(uri);
            return;
        }
        _image.Source = null;
    }

    private void UpdateActionBar()
    {
        var item = _boundDetail?.Item;
        var isProtected = item is not null && (item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked);
        var canDownload = !isProtected
            && item is not null
            && !string.IsNullOrWhiteSpace(item.BlobSha256)
            && _model.ImageBytes is null
            && _boundBridge is not null;
        _downloadFullButton.Visibility = canDownload ? Visibility.Visible : Visibility.Collapsed;
        _downloadFullButton.IsEnabled = canDownload && !_model.IsFetchingFullImage;

        if (!string.IsNullOrWhiteSpace(_model.FetchError))
        {
            _statusText.Text = _model.FetchError;
            _statusText.Visibility = Visibility.Visible;
        }
        else if (_model.ImageBytes is null && _model.ThumbnailBytes is { Length: > 0 })
        {
            _statusText.Text = "Showing cached thumbnail preview. Click Download Full Image to fetch original.";
            _statusText.Visibility = Visibility.Visible;
        }
        else
        {
            _statusText.Text = string.Empty;
            _statusText.Visibility = Visibility.Collapsed;
        }
    }

    private void ApplyZoom()
    {
        _scroll.ChangeView(null, null, (float)_model.ZoomScale);
    }
}

public sealed class MediaViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly MediaViewerModel _model;
    private readonly Image _posterImage = new() { MaxHeight = 220, Visibility = Visibility.Collapsed };
    private readonly MediaPlayerElement _player = new() { AreTransportControlsEnabled = true, MaxHeight = 320 };
    private readonly Button _downloadMediaButton = new() { Content = "Download Media", Visibility = Visibility.Collapsed };
    private readonly TextBlock _statusText = new() { Visibility = Visibility.Collapsed, TextWrapping = TextWrapping.Wrap };
    private readonly ListView _segmentsList = new() { MaxHeight = 160 };
    private readonly TextBox _transcriptBox = new() { AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, Height = 160 };
    private Action<string>? _onDraftChanged;
    private FfiItemDetail? _boundDetail;
    private TypicaWorkspaceBridge? _boundBridge;
    private CancellationTokenSource? _bindCts;
    private bool _syncing;
    private bool _pdfWebViewReady;
    private Uri? _expectedPdfUri;

    public MediaViewerControl(FfiItemKind kind)
    {
        _model = new MediaViewerModel(kind);

        var insertTimestampBtn = new Button { Content = "Insert Timestamp" };
        insertTimestampBtn.Click += (_, _) =>
        {
            var pos = _player.MediaPlayer?.PlaybackSession?.Position.TotalSeconds ?? _model.CurrentTimeSeconds;
            _model.Seek(pos);
            _model.InsertTimestampAtCurrentTime();
            _syncing = true;
            try
            {
                _transcriptBox.Text = _model.TranscriptText;
                RefreshSegments();
            }
            finally
            {
                _syncing = false;
            }
            _onDraftChanged?.Invoke(_model.SerializedContentInline());
        };

        _downloadMediaButton.Click += OnDownloadMediaClick;

        _segmentsList.SelectionChanged += (_, _) =>
        {
            if (_segmentsList.SelectedItem is MediaTranscriptSegment seg && _player.MediaPlayer is { } mp)
            {
                mp.PlaybackSession.Position = TimeSpan.FromSeconds(seg.TimestampSeconds);
            }
        };

        _transcriptBox.TextChanged += (_, _) =>
        {
            if (_syncing)
            {
                return;
            }
            _model.TranscriptText = _transcriptBox.Text;
            RefreshSegments();
            _onDraftChanged?.Invoke(_model.SerializedContentInline());
        };

        var controlsBar = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        controlsBar.Children.Add(insertTimestampBtn);
        controlsBar.Children.Add(_downloadMediaButton);

        var root = new StackPanel { Spacing = 8, Padding = new Thickness(8) };
        root.Children.Add(_posterImage);
        root.Children.Add(_player);
        root.Children.Add(controlsBar);
        root.Children.Add(_statusText);
        root.Children.Add(new TextBlock { Text = "Chapters / Transcript Segments" });
        root.Children.Add(_segmentsList);
        root.Children.Add(new TextBlock { Text = "Transcript" });
        root.Children.Add(_transcriptBox);
        Content = new ScrollViewer { Content = root };
    }

    public async void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _bindCts?.Cancel();
        _bindCts?.Dispose();
        var cts = new CancellationTokenSource();
        _bindCts = cts;
        var token = cts.Token;

        _boundDetail = detail;
        _boundBridge = bridge;
        _onDraftChanged = onDraftChanged;
        _syncing = true;
        try
        {
            _model.Load(detail.Item, bridge, draftContent);
            _transcriptBox.Text = _model.TranscriptText;
            RefreshSegments();
            UpdateMediaControls();
        }
        finally
        {
            _syncing = false;
        }

        _player.Source = _model.PlaybackUri is { } uri ? MediaSource.CreateFromUri(uri) : null;
        await RefreshPosterAsync();

        var isProtected = detail.Item.EncryptionMode == FfiEncryptionMode.E2eeV1 || detail.Item.DecryptionLocked;
        if (!isProtected && !string.IsNullOrWhiteSpace(detail.Item.BlobSha256))
        {
            await _model.LoadPosterThumbnailAsync(detail.Item, bridge, token);
            if (!token.IsCancellationRequested)
            {
                await RefreshPosterAsync();
                UpdateMediaControls();
            }
        }
    }

    private async void OnDownloadMediaClick(object sender, RoutedEventArgs e)
    {
        if (_boundDetail is null || _boundBridge is null)
        {
            return;
        }
        var token = _bindCts?.Token ?? CancellationToken.None;
        _downloadMediaButton.IsEnabled = false;
        try
        {
            await _model.FetchMediaBlobAsync(_boundDetail.Item, _boundBridge, pinned: true, token);
            if (!token.IsCancellationRequested)
            {
                _player.Source = _model.PlaybackUri is { } uri ? MediaSource.CreateFromUri(uri) : null;
                UpdateMediaControls();
            }
        }
        finally
        {
            UpdateMediaControls();
        }
    }

    private async Task RefreshPosterAsync()
    {
        if (_model.PosterImageBytes is { Length: > 0 } bytes)
        {
            var bmp = await WinUiImageHelper.DecodeBytesAsync(bytes);
            _posterImage.Source = bmp;
            _posterImage.Visibility = bmp is not null ? Visibility.Visible : Visibility.Collapsed;
            return;
        }
        if (_model.PosterUrl is { } posterUri)
        {
            _posterImage.Source = new BitmapImage(posterUri);
            _posterImage.Visibility = Visibility.Visible;
            return;
        }
        _posterImage.Source = null;
        _posterImage.Visibility = Visibility.Collapsed;
    }

    private void UpdateMediaControls()
    {
        var item = _boundDetail?.Item;
        var isProtected = item is not null && (item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked);
        var canDownload = !isProtected
            && item is not null
            && !string.IsNullOrWhiteSpace(item.BlobSha256)
            && !_model.IsUsingLocalCache
            && _boundBridge is not null;
        _downloadMediaButton.Visibility = canDownload ? Visibility.Visible : Visibility.Collapsed;
        _downloadMediaButton.IsEnabled = canDownload && !_model.IsFetchingMediaBlob;

        if (!string.IsNullOrWhiteSpace(_model.PlaybackError))
        {
            _statusText.Text = _model.PlaybackError;
            _statusText.Visibility = Visibility.Visible;
        }
        else
        {
            _statusText.Text = string.Empty;
            _statusText.Visibility = Visibility.Collapsed;
        }
    }

    private void RefreshSegments()
    {
        _segmentsList.Items.Clear();
        foreach (var seg in _model.Segments)
        {
            _segmentsList.Items.Add(seg);
        }
    }
}

public sealed class FileViewerControl : UserControl, ITypicaItemViewerControl
{
    private readonly FileViewerModel _model = new();
    private readonly TextBlock _summaryLabel = new();
    private readonly Button _downloadFileButton = new() { Content = "Download File", Visibility = Visibility.Collapsed };
    private readonly TextBlock _statusText = new() { Visibility = Visibility.Collapsed, TextWrapping = TextWrapping.Wrap };
    private readonly ListView _csvList = new() { Visibility = Visibility.Collapsed, MaxHeight = 260 };
    private readonly TextBox _textPreviewBox = new() { Visibility = Visibility.Collapsed, IsReadOnly = true, AcceptsReturn = true, Height = 220 };
    private readonly WebView2 _pdfWebView = new() { Visibility = Visibility.Collapsed, Height = 320 };
    private readonly TextBox _notesBox = new() { PlaceholderText = "Attachment notes", AcceptsReturn = true, Height = 100 };
    private Action<string>? _onDraftChanged;
    private FfiItemDetail? _boundDetail;
    private TypicaWorkspaceBridge? _boundBridge;
    private CancellationTokenSource? _bindCts;
    private bool _syncing;
    private bool _pdfWebViewReady;
    private Uri? _expectedPdfUri;

    public FileViewerControl()
    {
        _downloadFileButton.Click += OnDownloadFileClick;

        _notesBox.TextChanged += (_, _) =>
        {
            if (_syncing)
            {
                return;
            }
            _model.NotesText = _notesBox.Text;
            _onDraftChanged?.Invoke(_model.SerializedContentInline());
        };

        var stack = new StackPanel { Spacing = 8, Padding = new Thickness(8) };
        stack.Children.Add(_summaryLabel);
        stack.Children.Add(_downloadFileButton);
        stack.Children.Add(_statusText);
        stack.Children.Add(_pdfWebView);
        stack.Children.Add(_csvList);
        stack.Children.Add(_textPreviewBox);
        stack.Children.Add(new TextBlock { Text = "Notes" });
        stack.Children.Add(_notesBox);
        Content = new ScrollViewer { Content = stack };
    }

    public async void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _bindCts?.Cancel();
        _bindCts?.Dispose();
        var cts = new CancellationTokenSource();
        _bindCts = cts;

        _boundDetail = detail;
        _boundBridge = bridge;
        _onDraftChanged = onDraftChanged;
        var isProtected = detail.Item.EncryptionMode == FfiEncryptionMode.E2eeV1 || detail.Item.DecryptionLocked;
        byte[]? bytes = null;
        if (!isProtected && !string.IsNullOrWhiteSpace(detail.Item.BlobSha256))
        {
            bytes = bridge.GetCachedBlob(detail.Item.BlobSha256);
        }

        _syncing = true;
        try
        {
            _model.Load(detail.Item, bytes, contentOverride: draftContent);
            ApplyModelToUi();
        }
        finally
        {
            _syncing = false;
        }

        await RefreshPdfIfNeededAsync();
    }

    private async void OnDownloadFileClick(object sender, RoutedEventArgs e)
    {
        if (_boundDetail is null || _boundBridge is null)
        {
            return;
        }
        var token = _bindCts?.Token ?? CancellationToken.None;
        _downloadFileButton.IsEnabled = false;
        try
        {
            await _model.FetchFileBlobAsync(_boundDetail.Item, _boundBridge, pinned: true, token);
            if (!token.IsCancellationRequested)
            {
                _syncing = true;
                try
                {
                    ApplyModelToUi();
                }
                finally
                {
                    _syncing = false;
                }
                await RefreshPdfIfNeededAsync();
            }
        }
        finally
        {
            UpdateFileActionState();
        }
    }

    private void ApplyModelToUi()
    {
        _summaryLabel.Text = $"{_model.Filename} · {_model.MimeType} · {_model.ByteSize} bytes";
        _notesBox.Text = _model.NotesText;

        _pdfWebView.Visibility = _model.PreviewKind == FilePreviewKind.Pdf ? Visibility.Visible : Visibility.Collapsed;
        _csvList.Visibility = _model.PreviewKind == FilePreviewKind.Csv ? Visibility.Visible : Visibility.Collapsed;
        _textPreviewBox.Visibility = _model.PreviewKind == FilePreviewKind.Text ? Visibility.Visible : Visibility.Collapsed;

        _csvList.Items.Clear();
        if (_model.CsvData is { } csv)
        {
            _csvList.Items.Add(string.Join(" | ", csv.Headers));
            foreach (var row in csv.Rows.Take(200))
            {
                _csvList.Items.Add(string.Join(" | ", row));
            }
        }

        _textPreviewBox.Text = _model.TextPreview ?? string.Empty;
        UpdateFileActionState();
    }

    private void UpdateFileActionState()
    {
        var item = _boundDetail?.Item;
        var isProtected = item is not null && (item.EncryptionMode == FfiEncryptionMode.E2eeV1 || item.DecryptionLocked);
        var canDownload = !isProtected
            && item is not null
            && !string.IsNullOrWhiteSpace(item.BlobSha256)
            && _model.ByteSize == 0
            && _boundBridge is not null;
        _downloadFileButton.Visibility = canDownload ? Visibility.Visible : Visibility.Collapsed;
        _downloadFileButton.IsEnabled = canDownload && !_model.IsFetchingFileBlob;

        if (!string.IsNullOrWhiteSpace(_model.FetchError))
        {
            _statusText.Text = _model.FetchError;
            _statusText.Visibility = Visibility.Visible;
        }
        else
        {
            _statusText.Text = string.Empty;
            _statusText.Visibility = Visibility.Collapsed;
        }
    }

    private async Task RefreshPdfIfNeededAsync()
    {
        if (_model.PreviewKind != FilePreviewKind.Pdf || _model.LocalFilePath is not { } pdfPath)
        {
            _expectedPdfUri = null;
            return;
        }

        if (!Uri.TryCreate(pdfPath, UriKind.Absolute, out var pdfUri)
            || !pdfUri.IsFile
            || !pdfUri.LocalPath.EndsWith(".pdf", StringComparison.OrdinalIgnoreCase))
        {
            _expectedPdfUri = null;
            return;
        }

        try
        {
            if (!_pdfWebViewReady)
            {
                await _pdfWebView.EnsureCoreWebView2Async();
                _pdfWebView.CoreWebView2.Settings.IsScriptEnabled = false;
                _pdfWebView.CoreWebView2.Settings.AreDefaultContextMenusEnabled = false;
                _pdfWebView.CoreWebView2.NavigationStarting += (_, args) =>
                {
                    if (!Uri.TryCreate(args.Uri, UriKind.Absolute, out var targetUri)
                        || !targetUri.IsFile
                        || _expectedPdfUri is null
                        || Uri.Compare(
                            targetUri,
                            _expectedPdfUri,
                            UriComponents.AbsoluteUri,
                            UriFormat.SafeUnescaped,
                            StringComparison.OrdinalIgnoreCase) != 0)
                    {
                        args.Cancel = true;
                    }
                };
                _pdfWebViewReady = true;
            }

            if (!string.Equals(_model.LocalFilePath, pdfPath, StringComparison.Ordinal))
            {
                return;
            }

            _pdfWebView.CoreWebView2.Settings.IsScriptEnabled = false;
            _pdfWebView.CoreWebView2.Settings.AreDefaultContextMenusEnabled = false;
            _expectedPdfUri = pdfUri;
            _pdfWebView.Source = pdfUri;
        }
        catch
        {
        }
    }
}

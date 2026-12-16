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
    private readonly TextBox _captionBox = new() { PlaceholderText = "Caption" };
    private readonly TextBox _altBox = new() { PlaceholderText = "Alt text" };
    private readonly TextBox _ocrBox = new() { PlaceholderText = "OCR text", AcceptsReturn = true, Height = 80 };
    private Action<string>? _onDraftChanged;
    private bool _syncing;

    public ImageViewerControl()
    {
        _scroll.Content = _image;

        var zoomInBtn = new Button { Content = "+" };
        zoomInBtn.Click += (_, _) => { _model.ZoomIn(); ApplyZoom(); };
        var zoomOutBtn = new Button { Content = "-" };
        zoomOutBtn.Click += (_, _) => { _model.ZoomOut(); ApplyZoom(); };
        var resetBtn = new Button { Content = "100%" };
        resetBtn.Click += (_, _) => { _model.ResetZoom(); ApplyZoom(); };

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

        var metaPanel = new StackPanel { Spacing = 6 };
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
        _onDraftChanged = onDraftChanged;
        byte[]? bytes = null;
        if (!string.IsNullOrWhiteSpace(detail.Item.BlobSha256))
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
        }
        finally
        {
            _syncing = false;
        }

        if (bytes is not null && bytes.Length > 0)
        {
            try
            {
                using var stream = new InMemoryRandomAccessStream();
                await stream.WriteAsync(bytes.AsBuffer());
                stream.Seek(0);
                var bmp = new BitmapImage();
                await bmp.SetSourceAsync(stream);
                _image.Source = bmp;
            }
            catch
            {
                _image.Source = null;
            }
        }
        else if (_model.SourceUrl is { } uri)
        {
            _image.Source = new BitmapImage(uri);
        }
        else
        {
            _image.Source = null;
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
    private readonly MediaPlayerElement _player = new() { AreTransportControlsEnabled = true, MaxHeight = 320 };
    private readonly ListView _segmentsList = new() { MaxHeight = 160 };
    private readonly TextBox _transcriptBox = new() { AcceptsReturn = true, TextWrapping = TextWrapping.Wrap, Height = 160 };
    private Action<string>? _onDraftChanged;
    private bool _syncing;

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

        var root = new StackPanel { Spacing = 8, Padding = new Thickness(8) };
        root.Children.Add(_player);
        root.Children.Add(insertTimestampBtn);
        root.Children.Add(new TextBlock { Text = "Chapters / Transcript Segments" });
        root.Children.Add(_segmentsList);
        root.Children.Add(new TextBlock { Text = "Transcript" });
        root.Children.Add(_transcriptBox);
        Content = new ScrollViewer { Content = root };
    }

    public void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        _syncing = true;
        try
        {
            _model.Load(detail.Item, bridge, draftContent);
            _transcriptBox.Text = _model.TranscriptText;
            RefreshSegments();
        }
        finally
        {
            _syncing = false;
        }

        if (_model.PlaybackUri is { } uri)
        {
            _player.Source = MediaSource.CreateFromUri(uri);
        }
        else
        {
            _player.Source = null;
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
    private readonly ListView _csvList = new() { Visibility = Visibility.Collapsed, MaxHeight = 260 };
    private readonly TextBox _textPreviewBox = new() { Visibility = Visibility.Collapsed, IsReadOnly = true, AcceptsReturn = true, Height = 220 };
    private readonly WebView2 _pdfWebView = new() { Visibility = Visibility.Collapsed, Height = 320 };
    private readonly TextBox _notesBox = new() { PlaceholderText = "Attachment notes", AcceptsReturn = true, Height = 100 };
    private Action<string>? _onDraftChanged;
    private bool _syncing;

    public FileViewerControl()
    {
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
        stack.Children.Add(_pdfWebView);
        stack.Children.Add(_csvList);
        stack.Children.Add(_textPreviewBox);
        stack.Children.Add(new TextBlock { Text = "Notes" });
        stack.Children.Add(_notesBox);
        Content = new ScrollViewer { Content = stack };
    }

    public async void BindItem(FfiItemDetail detail, string draftContent, TypicaWorkspaceBridge bridge, Action<string>? onDraftChanged)
    {
        _onDraftChanged = onDraftChanged;
        byte[]? bytes = null;
        if (!string.IsNullOrWhiteSpace(detail.Item.BlobSha256))
        {
            bytes = bridge.GetCachedBlob(detail.Item.BlobSha256);
        }

        _syncing = true;
        try
        {
            _model.Load(detail.Item, bytes, contentOverride: draftContent);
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
        }
        finally
        {
            _syncing = false;
        }

        if (_model.PreviewKind == FilePreviewKind.Pdf && _model.LocalFilePath is { } pdfPath)
        {
            try
            {
                await _pdfWebView.EnsureCoreWebView2Async();
                _pdfWebView.Source = new Uri(pdfPath);
            }
            catch
            {
            }
        }
    }
}

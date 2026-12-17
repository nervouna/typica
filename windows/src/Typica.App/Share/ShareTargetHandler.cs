using System.Runtime.InteropServices.WindowsRuntime;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Share;
using Windows.ApplicationModel.DataTransfer;
using Windows.ApplicationModel.DataTransfer.ShareTarget;
using Windows.Storage;

namespace Typica.App.Share;

public sealed class ShareTargetHandler
{
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly ShareIngestionCoordinator _coordinator;

    public ShareTargetHandler(TypicaWorkspaceBridge bridge, string? stagedBlobsDirectory = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        var stagedDir = string.IsNullOrWhiteSpace(stagedBlobsDirectory)
            ? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Typica",
                "staged-blobs")
            : stagedBlobsDirectory;
        _coordinator = new ShareIngestionCoordinator(_bridge, stagedDir, new WinRtShareThumbnailGenerator());
    }

    public ShareIngestionCoordinator Coordinator => _coordinator;

    public async Task<IReadOnlyList<ShareIngestionPayload>> ExtractPayloadsAsync(DataPackageView data)
    {
        ArgumentNullException.ThrowIfNull(data);
        var title = data.Properties.Title;
        var description = data.Properties.Description;

        Uri? webLink = null;
        if (data.Contains(StandardDataFormats.WebLink))
        {
            webLink = await data.GetWebLinkAsync();
        }

        string? text = null;
        if (data.Contains(StandardDataFormats.Text))
        {
            var rawText = await data.GetTextAsync();
            if (!string.IsNullOrWhiteSpace(rawText))
            {
                text = rawText;
            }
        }

        string? htmlFragment = null;
        if (data.Contains(StandardDataFormats.Html))
        {
            var html = await data.GetHtmlFormatAsync();
            if (!string.IsNullOrWhiteSpace(html))
            {
                var fragment = HtmlFormatHelper.GetStaticFragment(html);
                if (!string.IsNullOrWhiteSpace(fragment))
                {
                    htmlFragment = fragment;
                }
            }
        }

        ShareIngestionPayload.ImagePayload? bitmap = null;
        if (data.Contains(StandardDataFormats.Bitmap))
        {
            var streamRef = await data.GetBitmapAsync();
            if (streamRef is not null)
            {
                using var stream = await streamRef.OpenReadAsync();
                var buf = new byte[stream.Size];
                await stream.ReadAsync(buf.AsBuffer(), (uint)buf.Length, Windows.Storage.Streams.InputStreamOptions.None);
                bitmap = new ShareIngestionPayload.ImagePayload(buf, "shared-image.png", "image/png", title);
            }
        }

        List<ShareIngestionPayload>? storagePayloads = null;
        if (data.Contains(StandardDataFormats.StorageItems))
        {
            var items = await data.GetStorageItemsAsync();
            storagePayloads = new List<ShareIngestionPayload>();
            foreach (var storageItem in items)
            {
                if (storageItem is StorageFile file)
                {
                    var buffer = await FileIO.ReadBufferAsync(file);
                    var bytes = buffer.ToArray();
                    var mime = string.IsNullOrWhiteSpace(file.ContentType)
                        ? SharePayloadClassifier.DefaultMimeType(SharePayloadClassifier.ClassifyKind(null, file.Name))
                        : file.ContentType;
                    var kind = SharePayloadClassifier.ClassifyKind(mime, file.Name);

                    storagePayloads.Add(kind switch
                    {
                        FfiItemKind.Image => new ShareIngestionPayload.ImagePayload(bytes, file.Name, mime, title),
                        FfiItemKind.Audio => new ShareIngestionPayload.AudioPayload(bytes, file.Name, mime, title),
                        FfiItemKind.Video => new ShareIngestionPayload.VideoPayload(bytes, file.Name, mime, title),
                        _ => new ShareIngestionPayload.FilePayload(bytes, file.Name, mime, title)
                    });
                }
            }
        }

        return SharePayloadClassifier.SelectPayloads(new ExtractedShareFormats(
            WebLink: webLink,
            Text: text,
            HtmlFragment: htmlFragment,
            Title: title,
            Description: description,
            Bitmap: bitmap,
            StorageItems: storagePayloads));
    }

    public async Task<IReadOnlyList<ShareIngestionResult>> HandleShareOperationAsync(
        ShareOperation operation,
        string? folderId = null,
        IReadOnlyList<string>? tagNames = null)
    {
        ArgumentNullException.ThrowIfNull(operation);
        operation.ReportStarted();
        try
        {
            var payloads = await ExtractPayloadsAsync(operation.Data);
            var ingested = new List<ShareIngestionResult>(payloads.Count);
            foreach (var payload in payloads)
            {
                ingested.Add(_coordinator.Ingest(payload, folderId: folderId, tagNames: tagNames));
            }
            operation.ReportDataRetrieved();
            operation.ReportCompleted();
            return ingested;
        }
        catch (Exception ex)
        {
            operation.ReportError(ex.Message);
            throw;
        }
    }

    public ShareIngestionResult CaptureQuickNote(
        string rawInput,
        FfiItemKind? kind = null,
        string? titleOverride = null,
        string? folderId = null,
        IReadOnlyList<string>? tagNames = null)
    {
        var payload = SharePayloadClassifier.DetectQuickCapturePayload(rawInput, kind, titleOverride);
        return _coordinator.Ingest(payload, titleOverride: titleOverride, folderId: folderId, tagNames: tagNames);
    }
}

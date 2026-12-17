using System.Runtime.InteropServices.WindowsRuntime;
using Typica.Core.Share;
using Windows.Graphics.Imaging;
using Windows.Storage;
using Windows.Storage.FileProperties;
using Windows.Storage.Streams;

namespace Typica.App.Share;

public sealed class WinRtShareThumbnailGenerator : IShareThumbnailGenerator
{
    public GeneratedThumbnail? GenerateImageThumbnail(byte[] imageBytes, string mimeType, int maxDimensionPx = 512)
    {
        if (imageBytes is not { Length: > 0 } || maxDimensionPx <= 0)
        {
            return null;
        }
        try
        {
            return Task.Run(async () =>
            {
                using var inputStream = new InMemoryRandomAccessStream();
                await inputStream.WriteAsync(imageBytes.AsBuffer());
                inputStream.Seek(0);

                var decoder = await BitmapDecoder.CreateAsync(inputStream);
                var rawW = decoder.PixelWidth;
                var rawH = decoder.PixelHeight;
                if (rawW == 0 || rawH == 0)
                {
                    return (GeneratedThumbnail?)null;
                }

                var longest = Math.Max(rawW, rawH);
                var scale = longest > (uint)maxDimensionPx ? (double)maxDimensionPx / longest : 1.0;
                var targetW = Math.Max(1u, (uint)Math.Round(rawW * scale));
                var targetH = Math.Max(1u, (uint)Math.Round(rawH * scale));

                var transform = new BitmapTransform
                {
                    ScaledWidth = targetW,
                    ScaledHeight = targetH,
                    InterpolationMode = BitmapInterpolationMode.Fant
                };

                using var softwareBitmap = await decoder.GetSoftwareBitmapAsync(
                    BitmapPixelFormat.Bgra8,
                    BitmapAlphaMode.Premultiplied,
                    transform,
                    ExifOrientationMode.RespectExifOrientation,
                    ColorManagementMode.DoNotColorManage);

                using var outputStream = new InMemoryRandomAccessStream();
                var encoder = await BitmapEncoder.CreateAsync(BitmapEncoder.PngEncoderId, outputStream);
                encoder.SetSoftwareBitmap(softwareBitmap);
                await encoder.FlushAsync();

                var size = checked((int)outputStream.Size);
                if (size <= 0)
                {
                    return (GeneratedThumbnail?)null;
                }
                outputStream.Seek(0);
                var bytes = new byte[size];
                await outputStream.ReadAsync(bytes.AsBuffer(), (uint)size, InputStreamOptions.None);
                return new GeneratedThumbnail(bytes, "image/png");
            }).GetAwaiter().GetResult();
        }
        catch
        {
            return null;
        }
    }

    public GeneratedThumbnail? GenerateVideoPoster(string videoFilePath, string mimeType, int maxDimensionPx = 512)
    {
        if (string.IsNullOrWhiteSpace(videoFilePath) || !File.Exists(videoFilePath) || maxDimensionPx <= 0)
        {
            return null;
        }
        try
        {
            return Task.Run(async () =>
            {
                var file = await StorageFile.GetFileFromPathAsync(Path.GetFullPath(videoFilePath));
                using var thumb = await file.GetThumbnailAsync(ThumbnailMode.VideosView, (uint)maxDimensionPx);
                if (thumb is null || thumb.Size == 0)
                {
                    return (GeneratedThumbnail?)null;
                }
                var size = checked((int)thumb.Size);
                var bytes = new byte[size];
                await thumb.ReadAsync(bytes.AsBuffer(), (uint)size, InputStreamOptions.None);
                var thumbMime = string.IsNullOrWhiteSpace(thumb.ContentType) ? "image/png" : thumb.ContentType;
                return new GeneratedThumbnail(bytes, thumbMime);
            }).GetAwaiter().GetResult();
        }
        catch
        {
            return null;
        }
    }
}

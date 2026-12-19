using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Typica.Core.Viewers;
using Xunit;

namespace Typica.Core.Tests.Viewers;

public sealed class AllFormatViewersTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly TypicaWorkspaceBridge _bridge;

    public AllFormatViewersTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-viewers-{Guid.NewGuid():N}");
        _bridge = TypicaWorkspaceBridge.OpenInMemory(Path.Combine(_tempRoot, "blobs"));
    }

    public void Dispose()
    {
        _bridge.Dispose();
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    [Fact]
    public void ViewerCapabilityRegistryCoversAll11ItemKinds()
    {
        var allKinds = Enum.GetValues<FfiItemKind>();
        Assert.Equal(11, allKinds.Length);
        foreach (var kind in allKinds)
        {
            var desc = ViewerCapabilityRegistry.Describe(kind);
            Assert.Equal(kind, desc.Kind);
            Assert.NotEmpty(desc.SupportedModes);
        }
    }

    [Fact]
    public void PlaintextLinkAndSandboxedHtmlViewerModelsWork()
    {
        var plain = new PlaintextViewerModel();
        plain.Load("line 1\nline 2\nline 3", "text/plain");
        Assert.Equal(3, plain.LineCount);
        Assert.Equal("Plain Text", plain.LanguageLabel);

        var link = new LinkViewerModel();
        link.Load(
            "{\"url\":\"https://typica.example/doc\",\"site_name\":\"Typica Docs\",\"description\":\"Spec\",\"notes\":\"See [[abc123|Ref]]\",\"snapshot_html\":\"<h1>Cached</h1><p>Offline body</p>\"}",
            ["docs", "spec"]);
        Assert.Equal("https://typica.example/doc", link.OpenableUrl?.ToString());
        Assert.True(link.HasOfflineSnapshot);
        Assert.Single(link.ExtractedLinks);
        Assert.Equal("abc123", link.ExtractedLinks[0].TargetId);
        Assert.Contains("Cached", link.SnapshotPlainPreview());
        link.AddTag("windows");
        link.SetNotes("Updated [[xyz]]");
        var serializedLink = link.SerializedContentInline();
        var reloadedLink = new LinkViewerModel();
        reloadedLink.Load(serializedLink, link.Tags);
        Assert.Equal("Updated [[xyz]]", reloadedLink.Notes);
        Assert.Contains("windows", reloadedLink.Tags);

        var dirtyHtml = "<h1>Title</h1><script>alert(1)</script><p onclick=\"evil()\">Safe <a href=\"javascript:bad()\">bad</a> <a href=\"https://example.com\">ok</a></p><iframe src=\"https://evil.com\"></iframe>";
        var sanitized = HtmlSanitizer.Sanitize(dirtyHtml);
        Assert.DoesNotContain("<script", sanitized.SanitizedHtml, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("onclick", sanitized.SanitizedHtml, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("javascript:", sanitized.SanitizedHtml, StringComparison.OrdinalIgnoreCase);
        Assert.DoesNotContain("<iframe", sanitized.SanitizedHtml, StringComparison.OrdinalIgnoreCase);
        Assert.Contains("https://example.com", sanitized.SanitizedHtml, StringComparison.Ordinal);
        Assert.True(sanitized.StrippedElements >= 2);
        Assert.True(sanitized.StrippedAttributes >= 2);

        var htmlModel = new HtmlViewerModel();
        Assert.False(htmlModel.JavaScriptEnabled);
        Assert.False(htmlModel.AllowExternalNavigation);
        htmlModel.Load(dirtyHtml);
        Assert.Contains("Title", htmlModel.PlainPreview);
        Assert.DoesNotContain("alert(1)", htmlModel.PlainPreview);
        Assert.True(htmlModel.ShouldAllowNavigation(new Uri("about:blank"), isUserInitiated: false));
        Assert.False(htmlModel.ShouldAllowNavigation(new Uri("https://example.com"), isUserInitiated: true));
    }

    [Fact]
    public void JsonJsonlAndXmlTreeViewerModelsSupportQueriesPaginationAndSvgSafety()
    {
        var jsonText = "{\"user\":{\"name\":\"Ada\",\"scores\":[10,20]},\"active\":true}";
        var jsonModel = new JsonTreeModel();
        jsonModel.Load(jsonText);
        Assert.True(jsonModel.IsValid);
        Assert.Single(jsonModel.Roots);
        Assert.Equal("$", jsonModel.Roots[0].Id);
        Assert.Equal(2, jsonModel.Roots[0].Children.Count);

        jsonModel.JsonPathQuery = "$.user.name";
        jsonModel.EvaluateQuery(jsonText);
        Assert.Null(jsonModel.JsonPathError);
        Assert.Contains("Ada", jsonModel.JsonPathResult);

        var pretty = jsonModel.FormatSource(jsonText, pretty: true);
        Assert.NotNull(pretty);
        Assert.Contains("\n", pretty);
        var patched = jsonModel.ApplyPatch(jsonText, "[{\"op\":\"replace\",\"path\":\"/user/name\",\"value\":\"Grace\"}]");
        Assert.NotNull(patched);
        Assert.Contains("Grace", patched);

        jsonModel.Load("{bad");
        Assert.False(jsonModel.IsValid);
        Assert.NotNull(jsonModel.ValidationError);

        var lines = Enumerable.Range(1, 30)
            .Select(i => $"{{\"id\":{i},\"group\":\"{(i % 2 == 0 ? "even" : "odd")}\"}}")
            .ToArray();
        var jsonlPath = Path.Combine(_tempRoot, "rows.jsonl");
        Directory.CreateDirectory(_tempRoot);
        File.WriteAllText(jsonlPath, string.Join("\n", lines));

        var jsonlModel = new JsonlTableModel(pageSize: 10);
        jsonlModel.LoadFile(jsonlPath);
        Assert.Null(jsonlModel.ErrorMessage);
        Assert.Equal(30UL, jsonlModel.TotalLines);
        Assert.Equal(10, jsonlModel.Rows.Count);
        Assert.Equal(1, jsonlModel.CurrentPage);
        Assert.Equal(3, jsonlModel.TotalPages);
        Assert.Contains(jsonlModel.Columns, c => c.Name == "group" && c.FieldType == "string");

        jsonlModel.NextPage();
        Assert.Equal(2, jsonlModel.CurrentPage);
        Assert.Equal("11", jsonlModel.Rows[0].Cells["id"]);

        jsonlModel.ApplyFilter("group", JsonlFilterOperator.Eq, "even", ["id"]);
        Assert.Equal(15UL, jsonlModel.MatchedRows);
        Assert.Equal("2", jsonlModel.Rows[0].Cells["id"]);
        Assert.False(jsonlModel.Rows[0].Cells.ContainsKey("group"));

        var xmlText = "<catalog><book id=\"b1\"><title>Typica</title></book><book id=\"b2\"><title>Notes</title></book></catalog>";
        var xmlModel = new XmlTreeModel();
        xmlModel.Load(xmlText, "application/xml");
        Assert.Null(xmlModel.ParseError);
        Assert.NotNull(xmlModel.Root);
        Assert.Equal("catalog", xmlModel.Root.Tag);
        Assert.Equal(2, xmlModel.Root.Children.Count);

        xmlModel.XPathQuery = "//book[@id='b2']/title";
        xmlModel.EvaluateXPath(xmlText);
        Assert.Null(xmlModel.XPathError);
        Assert.Single(xmlModel.XPathResults);
        Assert.Equal("Notes", xmlModel.XPathResults[0].Text);

        var svgText = "<svg width=\"100\" height=\"60\"><script>alert(1)</script><rect width=\"100\" height=\"60\"/></svg>";
        xmlModel.Load(svgText, "image/svg+xml");
        Assert.True(xmlModel.IsSvg);
        Assert.NotNull(xmlModel.SanitizedSvg);
        Assert.DoesNotContain("<script", xmlModel.SanitizedSvg, StringComparison.OrdinalIgnoreCase);
        var svgDoc = xmlModel.BuildSvgPreviewDocument();
        Assert.Contains("Content-Security-Policy", svgDoc);
    }

    [Fact]
    public void ImageAudioVideoAndFileViewersWorkWithCachedBlobsAndDraftSync()
    {
        var imageModel = new ImageViewerModel();
        var pngBytes = new byte[] { 0x89, 0x50, 0x4E, 0x47 };
        var imgItem = _bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.Image, "Diagram", "{\"caption\":\"Arch\",\"alt\":\"Flow\",\"ocr_text\":\"SyncHub\"}", null, [], false, false));
        imageModel.Load(imgItem.Item, pngBytes);
        Assert.Equal("Arch", imageModel.Caption);
        Assert.Equal("Flow", imageModel.AltText);
        Assert.Equal("SyncHub", imageModel.OcrText);
        imageModel.ZoomIn();
        Assert.True(imageModel.ZoomScale > 1.0);
        imageModel.ResetZoom();
        Assert.Equal(1.0, imageModel.ZoomScale, 3);
        imageModel.Caption = "Updated";
        Assert.Contains("Updated", imageModel.SerializedContentInline());

        var audioBytes = Encoding.UTF8.GetBytes("ID3cachedaudio");
        var sha = Convert.ToHexString(SHA256.HashData(audioBytes)).ToLowerInvariant();
        _bridge.PutCachedBlob(sha, audioBytes, pinned: false);

        var audioItem = new FfiItem(
            Id: "aud-1",
            Kind: FfiItemKind.Audio,
            MimeType: "audio/mpeg",
            Title: "Voice Memo",
            ContentInline: "{\"url\":\"https://cdn.example.com/audio.mp3\",\"transcript\":\"[00:05] Intro\\n[01:15] Summary\",\"notes\":\"Sync\"}",
            BlobSha256: sha,
            FolderId: null,
            EncryptionMode: FfiEncryptionMode.None,
            DecryptionLocked: false,
            Pinned: false,
            Revision: 1,
            CreatedAt: 1,
            UpdatedAt: 1,
            DeletedAt: null);

        var mediaModel = new MediaViewerModel(FfiItemKind.Audio);
        mediaModel.Load(audioItem, _bridge);
        Assert.True(mediaModel.IsUsingLocalCache);
        Assert.Equal("https://cdn.example.com/audio.mp3", mediaModel.SourceUrl?.ToString());
        Assert.Equal(2, mediaModel.Segments.Count);
        Assert.Equal(5.0, mediaModel.Segments[0].TimestampSeconds, 3);
        Assert.Equal(75.0, mediaModel.Segments[1].TimestampSeconds, 3);

        mediaModel.Seek(82.0);
        mediaModel.InsertTimestampAtCurrentTime();
        Assert.Contains("[01:22]", mediaModel.TranscriptText);
        var rangeHeader = MediaViewerModel.BuildHttpRangeHeaderValue(0, 65535);
        Assert.Equal("bytes=0-65535", rangeHeader);

        var serializedMedia = JsonDocument.Parse(mediaModel.SerializedContentInline()).RootElement;
        Assert.Equal("https://cdn.example.com/audio.mp3", serializedMedia.GetProperty("url").GetString());

        var videoItem = audioItem with
        {
            Id = "vid-1",
            Kind = FfiItemKind.Video,
            MimeType = "video/mp4",
            ContentInline = "{\"stream_url\":\"https://cdn.example.com/video.mp4\",\"notes\":\"Demo\"}"
        };
        var videoModel = new MediaViewerModel(FfiItemKind.Video);
        videoModel.Load(videoItem, _bridge);
        Assert.Equal("https://cdn.example.com/video.mp4", videoModel.SourceUrl?.ToString());
        Assert.True(videoModel.IsUsingLocalCache);

        var csvBytes = Encoding.UTF8.GetBytes("name,role,score\n\"Ada, Lovelace\",engineer,99\nBob,researcher,88");
        var csvItem = _bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.File, "metrics.csv", "{\"filename\":\"metrics.csv\",\"notes\":\"Q1\"}", null, [], false, false));
        var fileModel = new FileViewerModel();
        fileModel.Load(csvItem.Item, csvBytes, mimeTypeOverride: "text/csv");
        Assert.Equal(FilePreviewKind.Csv, fileModel.PreviewKind);
        Assert.NotNull(fileModel.CsvData);
        Assert.Equal(["name", "role", "score"], fileModel.CsvData.Headers);
        Assert.Equal("Ada, Lovelace", fileModel.CsvData.Rows[0][0]);
        Assert.Equal("Q1", fileModel.NotesText);

        var pdfItem = _bridge.CreateItem(new FfiItemCreate(null, FfiItemKind.File, "paper.pdf", "", null, [], false, false));
        fileModel.Load(pdfItem.Item, Encoding.UTF8.GetBytes("%PDF-1.7"), mimeTypeOverride: "application/pdf");
        Assert.Equal(FilePreviewKind.Pdf, fileModel.PreviewKind);

        var sync = new ViewerDraftSyncCoordinator();
        var draft = audioItem.ContentInline!;
        sync.RecordLoadedBaseline(mediaModel.SerializedContentInline());
        mediaModel.NotesText = "Updated note";
        var updatedDraft = sync.PushModelDraft(mediaModel.SerializedContentInline(), draft);
        Assert.Contains("Updated note", updatedDraft);
        Assert.False(sync.ShouldReloadForSourceTextChange(updatedDraft));
        Assert.True(sync.ShouldReloadForSourceTextChange("{}"));
    }

    [Fact]
    public void JsonlTableModelRevealSourceRangeAndRowSelectionSyncAcrossPages()
    {
        var jsonlText = string.Join(
            "\r\n",
            "{\"id\":1,\"msg\":\"alpha\"}",
            "",
            "{\"id\":2,\"msg\":\"beta\"}",
            "{\"id\":3,\"msg\":\"gamma\"}",
            "{\"id\":4,\"msg\":\"delta\"}",
            "{\"id\":5,\"msg\":\"alpha\"}");

        var normalizedText = JsonlTableModel.NormalizeLineEndings(jsonlText);

        var model = new JsonlTableModel(pageSize: 2);
        model.LoadInline(jsonlText);

        Assert.Equal(5UL, model.TotalLines);
        Assert.Equal(1, model.CurrentPage);
        Assert.Equal(3, model.TotalPages);

        var rawDeltaOffset = jsonlText.IndexOf("delta", StringComparison.Ordinal);
        var deltaOffset = normalizedText.IndexOf("delta", StringComparison.Ordinal);
        Assert.Equal(deltaOffset, JsonlTableModel.MapRawOffsetToLf(jsonlText, rawDeltaOffset));
        var revealedRow = model.RevealSourceRange(deltaOffset, "delta".Length);
        Assert.NotNull(revealedRow);
        Assert.Equal(4, revealedRow.RowIndex);
        Assert.Equal(2, model.CurrentPage);
        Assert.Equal("4", revealedRow.Cells["id"]);

        Assert.True(model.TryGetSourceRangeForRow(revealedRow.RowIndex, out var rowRange));
        Assert.Equal("{\"id\":4,\"msg\":\"delta\"}", normalizedText.Substring(rowRange.Start, rowRange.Length));
        var rawRowRange = JsonlTableModel.MapLfRangeToRaw(jsonlText, rowRange.Start, rowRange.Length);
        Assert.Equal("{\"id\":4,\"msg\":\"delta\"}", jsonlText.Substring(rawRowRange.Start, rawRowRange.Length));

        var lastAlphaOffset = normalizedText.LastIndexOf("alpha", StringComparison.Ordinal);
        var lastRow = model.RevealSourceRange(lastAlphaOffset, "alpha".Length);
        Assert.NotNull(lastRow);
        Assert.Equal(5, lastRow.RowIndex);
        Assert.Equal(3, model.CurrentPage);

        model.ApplyFilter("msg", JsonlFilterOperator.Eq, "alpha");
        Assert.Equal(2UL, model.MatchedRows);
        Assert.Null(model.RevealSourceRange(deltaOffset, "delta".Length));
        Assert.False(model.TryGetSourceRangeForRow(1, out _));
    }

    [Fact]
    public void JsonlTableModelNormalizesBareCarriageReturnAndCrlfWithUtf16OffsetMapping()
    {
        var bareCrJsonl = "{\"id\":1,\"msg\":\"alpha\"}\r{\"id\":2,\"msg\":\"beta\"}\r\r{\"id\":3,\"msg\":\"gamma\"}";
        var normalizedBareCr = JsonlTableModel.NormalizeLineEndings(bareCrJsonl);
        Assert.Equal("{\"id\":1,\"msg\":\"alpha\"}\n{\"id\":2,\"msg\":\"beta\"}\n\n{\"id\":3,\"msg\":\"gamma\"}", normalizedBareCr);

        var bareCrModel = new JsonlTableModel(pageSize: 10);
        bareCrModel.LoadInline(bareCrJsonl);
        Assert.Null(bareCrModel.ErrorMessage);
        Assert.Equal(3UL, bareCrModel.TotalLines);
        Assert.Equal(3, bareCrModel.Rows.Count);
        Assert.Equal("alpha", bareCrModel.Rows[0].Cells["msg"]);
        Assert.Equal("beta", bareCrModel.Rows[1].Cells["msg"]);
        Assert.Equal("gamma", bareCrModel.Rows[2].Cells["msg"]);

        var gammaLfOffset = normalizedBareCr.IndexOf("gamma", StringComparison.Ordinal);
        var gammaRow = bareCrModel.RevealSourceRange(gammaLfOffset, "gamma".Length);
        Assert.NotNull(gammaRow);
        Assert.Equal(3, gammaRow.RowIndex);
        Assert.True(bareCrModel.TryGetSourceRangeForRow(2, out var secondRowRange));
        Assert.Equal("{\"id\":2,\"msg\":\"beta\"}", normalizedBareCr.Substring(secondRowRange.Start, secondRowRange.Length));

        var mixedRaw = "{\"id\":1}\r\n{\"id\":2}\r{\"id\":3}\n{\"id\":4}";
        var mixedLf = JsonlTableModel.NormalizeLineEndings(mixedRaw);
        Assert.Equal("{\"id\":1}\n{\"id\":2}\n{\"id\":3}\n{\"id\":4}", mixedLf);

        var mixedModel = new JsonlTableModel(pageSize: 10);
        mixedModel.LoadInline(mixedRaw);
        Assert.Null(mixedModel.ErrorMessage);
        Assert.Equal(4UL, mixedModel.TotalLines);

        var row3LfStart = mixedLf.IndexOf("{\"id\":3}", StringComparison.Ordinal);
        var row3RawStart = mixedRaw.IndexOf("{\"id\":3}", StringComparison.Ordinal);
        Assert.Equal(row3LfStart + 1, row3RawStart);
        Assert.Equal(row3LfStart, JsonlTableModel.MapRawOffsetToLf(mixedRaw, row3RawStart));
        Assert.Equal(row3RawStart, JsonlTableModel.MapLfOffsetToRaw(mixedRaw, row3LfStart));

        var rawCrlfSpan = JsonlTableModel.MapLfRangeToRaw(mixedRaw, 8, 1);
        Assert.Equal(new Utf16Range(8, 2), rawCrlfSpan);
        Assert.Equal(new Utf16Range(8, 1), JsonlTableModel.MapRawRangeToLf(mixedRaw, 8, 2));
        Assert.Equal(8, JsonlTableModel.MapRawOffsetToLf(mixedRaw, 9));

        var row4RangeLf = new Utf16Range(mixedLf.IndexOf("{\"id\":4}", StringComparison.Ordinal), 8);
        var row4RangeRaw = JsonlTableModel.MapLfRangeToRaw(mixedRaw, row4RangeLf.Start, row4RangeLf.Length);
        Assert.Equal("{\"id\":4}", mixedRaw.Substring(row4RangeRaw.Start, row4RangeRaw.Length));
        Assert.Equal(row4RangeLf, JsonlTableModel.MapRawRangeToLf(mixedRaw, row4RangeRaw.Start, row4RangeRaw.Length));

        Assert.Equal(string.Empty, JsonlTableModel.NormalizeLineEndings(null));
        Assert.Equal(0, JsonlTableModel.MapRawOffsetToLf(null, 5));
        Assert.Equal(0, JsonlTableModel.MapLfOffsetToRaw(null, 5));
        Assert.Equal(0, JsonlTableModel.MapRawOffsetToLf(mixedRaw, -3));
        Assert.Equal(0, JsonlTableModel.MapLfOffsetToRaw(mixedRaw, -3));
        Assert.Equal(mixedLf.Length, JsonlTableModel.MapRawOffsetToLf(mixedRaw, mixedRaw.Length + 20));
        Assert.Equal(mixedRaw.Length, JsonlTableModel.MapLfOffsetToRaw(mixedRaw, mixedLf.Length + 20));
        Assert.Equal(new Utf16Range(0, 0), JsonlTableModel.MapRawRangeToLf(null, 0, 5));
        Assert.Equal(new Utf16Range(0, 0), JsonlTableModel.MapLfRangeToRaw(null, 0, 5));
    }

    [Fact]
    public void JsonlTableModelAlignsDraftAndViewerSelectionCoordinatesAcrossCrlfAndCr()
    {
        var crlfDraft = "{\"id\":1,\"msg\":\"alpha\"}\r\n{\"id\":2,\"msg\":\"beta\"}\r\n{\"id\":3,\"msg\":\"gamma\"}";
        var lfViewer = JsonlTableModel.NormalizeLineEndings(crlfDraft);
        var crViewer = lfViewer.Replace('\n', '\r');

        var model = new JsonlTableModel(pageSize: 2);
        model.LoadInline(crlfDraft);

        Assert.Equal(crlfDraft, model.RawInlineText);
        var gammaDraftStart = crlfDraft.IndexOf("gamma", StringComparison.Ordinal);
        var gammaViewerLf = model.MapDraftRangeToViewer(lfViewer, gammaDraftStart, "gamma".Length);
        var gammaViewerCr = model.MapDraftRangeToViewer(crViewer, gammaDraftStart, "gamma".Length);
        Assert.Equal(lfViewer.IndexOf("gamma", StringComparison.Ordinal), gammaViewerLf.Start);
        Assert.Equal("gamma", lfViewer.Substring(gammaViewerLf.Start, gammaViewerLf.Length));
        Assert.Equal("gamma", crViewer.Substring(gammaViewerCr.Start, gammaViewerCr.Length));

        var revealedGamma = model.RevealDraftRange(gammaDraftStart, "gamma".Length);
        Assert.NotNull(revealedGamma);
        Assert.Equal(3, revealedGamma.RowIndex);
        Assert.Equal(2, model.CurrentPage);

        Assert.True(model.TryGetDraftRangeForRow(2, out var row2DraftRange));
        Assert.Equal("{\"id\":2,\"msg\":\"beta\"}", crlfDraft.Substring(row2DraftRange.Start, row2DraftRange.Length));

        Assert.Equal(
            new Utf16Range(gammaDraftStart, "gamma".Length),
            model.MapViewerRangeToDraft(lfViewer, gammaViewerLf.Start, gammaViewerLf.Length));
        Assert.Equal(
            new Utf16Range(gammaDraftStart, "gamma".Length),
            model.MapViewerRangeToDraft(crViewer, gammaViewerCr.Start, gammaViewerCr.Length));

        var bareCrDraft = "{\"id\":1,\"msg\":\"alpha\"}\r{\"id\":2,\"msg\":\"beta\"}\r{\"id\":3,\"msg\":\"gamma\"}";
        model.LoadInline(bareCrDraft);
        Assert.Equal(bareCrDraft, model.RawInlineText);

        var bareCrGammaStart = bareCrDraft.IndexOf("gamma", StringComparison.Ordinal);
        var bareCrViewerLf = model.MapDraftRangeToViewer(lfViewer, bareCrGammaStart, "gamma".Length);
        Assert.Equal("gamma", lfViewer.Substring(bareCrViewerLf.Start, bareCrViewerLf.Length));
        Assert.Equal(
            new Utf16Range(bareCrGammaStart, "gamma".Length),
            model.MapViewerRangeToDraft(lfViewer, bareCrViewerLf.Start, bareCrViewerLf.Length));

        var bareCrRow = model.RevealDraftRange(bareCrGammaStart, "gamma".Length);
        Assert.NotNull(bareCrRow);
        Assert.Equal(3, bareCrRow.RowIndex);
    }
}

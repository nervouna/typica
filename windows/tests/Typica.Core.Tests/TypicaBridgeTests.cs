using System.Text;
using Typica.Core;
using Typica.Core.Ffi;
using Xunit;

namespace Typica.Core.Tests;

public sealed class TypicaBridgeTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly TypicaWorkspaceBridge _bridge;

    public TypicaBridgeTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-bridge-{Guid.NewGuid():N}");
        var blobsDir = Path.Combine(_tempRoot, "blobs");
        _bridge = TypicaWorkspaceBridge.OpenInMemory(blobsDir);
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
    public void WorkspaceCrudRevisionsAndBacklinksRoundTripOverRealFfi()
    {
        var folder = _bridge.CreateFolder("Projects");
        Assert.False(folder.IsVault);

        var target = _bridge.CreateItem(new FfiItemCreate(
            Id: null,
            Kind: FfiItemKind.Markdown,
            Title: "Architecture Target",
            ContentInline: "# Target\nCore design specification.",
            FolderId: folder.Id,
            TagNames: ["spec", "rust"],
            Pinned: true,
            Encrypt: false));

        var linker = _bridge.CreateItem(new FfiItemCreate(
            Id: null,
            Kind: FfiItemKind.Markdown,
            Title: "Meeting Notes",
            ContentInline: $"See [[{target.Item.Id}]] for details.",
            FolderId: folder.Id,
            TagNames: ["notes"],
            Pinned: false,
            Encrypt: false));

        Assert.True(_bridge.OutboxPendingCount() >= 3);

        var fetched = _bridge.GetItem(target.Item.Id);
        Assert.NotNull(fetched);
        Assert.Equal("Architecture Target", fetched.Item.Title);
        Assert.Equal(2, fetched.Tags.Count);

        var patched = _bridge.PatchItem(target.Item.Id, new FfiItemPatch(
            Title: "Architecture Target v2",
            ContentInline: "# Target v2\nUpdated body.",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: true,
            Archived: null,
            TagNames: null,
            BaseRevision: fetched.Item.Revision));

        Assert.True(patched.Item.Revision > fetched.Item.Revision);

        var revisions = _bridge.ListItemRevisions(target.Item.Id);
        Assert.True(revisions.Count >= 2);

        var restored = _bridge.RestoreItemRevision(target.Item.Id, fetched.Item.Revision);
        Assert.Equal("Architecture Target", restored.Item.Title);

        var backlinks = _bridge.GetBacklinks(target.Item.Id);
        Assert.Contains(backlinks, b => b.Item.Id == linker.Item.Id);

        _bridge.DeleteItem(linker.Item.Id, permanent: false);
        var active = _bridge.ListItems(new FfiItemFilter(null, null, false, null, false, 50, 0));
        Assert.DoesNotContain(active, i => i.Id == linker.Item.Id);
    }

    [Fact]
    public void FormatParsersMarkdownKeymapThemeAndBlobsRoundTrip()
    {
        using var mdDoc = TypicaWorkspaceBridge.ParseMarkdown("# Title\n\n[[wiki-target]] and `code`");
        Assert.True(mdDoc.Blocks().Count >= 2);
        var edited = mdDoc.ApplyUtf16Edit(0, 7, "# Hello");
        Assert.StartsWith("# Hello", edited.Source, StringComparison.Ordinal);

        var extracted = TypicaWorkspaceBridge.ExtractLinks("Jump to [[note-alpha]] now.");
        Assert.Contains(extracted, link => link.TargetId == "note-alpha");

        var prettyJson = TypicaWorkspaceBridge.FormatJson("{\"b\":2,\"a\":1}", pretty: true);
        Assert.Contains("\n", prettyJson);
        TypicaWorkspaceBridge.ValidateJson(prettyJson);
        Assert.Contains("1", TypicaWorkspaceBridge.EvaluateJsonPath(prettyJson, "$.a"));

        var jsonlViewport = TypicaWorkspaceBridge.QueryJsonlText(
            "{\"id\":1,\"env\":\"prod\"}\n{\"id\":2,\"env\":\"dev\"}\n",
            filterField: "env",
            filterOp: "eq",
            filterValue: "prod",
            fields: ["id", "env"],
            offset: 0,
            limit: 10);
        Assert.Equal(1UL, jsonlViewport.MatchedRows);

        var xmlNodes = TypicaWorkspaceBridge.QueryXmlNodes("<root><note id=\"1\">hi</note></root>", "//note");
        Assert.Single(xmlNodes);
        Assert.Equal("hi", xmlNodes[0].Text);

        var presets = TypicaWorkspaceBridge.BuiltinThemePresets();
        Assert.Contains(presets, t => t.Id == "light");
        Assert.Contains(presets, t => t.Id == "dark");
        Assert.Contains(presets, t => t.Id == "high-contrast");
        Assert.Equal(FfiThemeAppearance.Dark, TypicaWorkspaceBridge.ResolveTheme("dark").Appearance);

        using var keymap = TypicaWorkspaceBridge.CreateKeymapEngine(FfiKeymapMode.Vim);
        Assert.Equal(FfiKeymapMode.Vim, keymap.Mode());
        Assert.True(TypicaWorkspaceBridge.ListKeymapCommands().Count > 0);
        var keyOutput = keymap.ProcessKey("j", new FfiKeyModifiers(false, false, false, false));
        Assert.True(keyOutput.Consumed || keyOutput.Commands.Count > 0);

        var payload = Encoding.UTF8.GetBytes("binary-blob-fixture");
        var sha256 = _bridge.RegisterLocalBlob("text/plain", payload, pinned: true);
        var roundTripped = _bridge.GetCachedBlob(sha256);
        Assert.Equal(payload, roundTripped);
    }

    [Fact]
    public void VaultEncryptionAndLocalPinVerificationRoundTrip()
    {
        var setup = _bridge.SetupVault("correct horse battery staple");
        Assert.False(string.IsNullOrWhiteSpace(setup.RecoveryKeyMnemonic));
        Assert.True(_bridge.IsVaultUnlocked());

        var secret = _bridge.CreateItem(new FfiItemCreate(
            Id: null,
            Kind: FfiItemKind.Markdown,
            Title: "Vault Secret",
            ContentInline: "Top secret payload",
            FolderId: null,
            TagNames: ["vault"],
            Pinned: false,
            Encrypt: true));
        Assert.Equal(FfiEncryptionMode.E2eeV1, secret.Item.EncryptionMode);

        _bridge.LockVault();
        Assert.False(_bridge.IsVaultUnlocked());
        var lockedDetail = _bridge.GetItem(secret.Item.Id);
        Assert.NotNull(lockedDetail);
        Assert.True(lockedDetail.Item.DecryptionLocked);

        Assert.False(_bridge.UnlockVault("wrong passphrase"));
        Assert.True(_bridge.UnlockVault("correct horse battery staple"));
        var unlockedDetail = _bridge.GetItem(secret.Item.Id);
        Assert.NotNull(unlockedDetail);
        Assert.False(unlockedDetail.Item.DecryptionLocked);
        Assert.Equal("Top secret payload", unlockedDetail.Item.ContentInline);

        _bridge.SetLocalPin("258046");
        Assert.True(_bridge.VerifyLocalPin("258046"));
        Assert.False(_bridge.VerifyLocalPin("000000"));
    }
}

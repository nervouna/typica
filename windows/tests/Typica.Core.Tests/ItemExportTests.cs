using System.Text;
using System.Text.Json;
using Typica.Core;
using Typica.Core.Editor;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Xunit;

namespace Typica.Core.Tests;

public sealed class ItemExportTests : IDisposable
{
    private readonly string _tempRoot;

    public ItemExportTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-export-{Guid.NewGuid():N}");
        Directory.CreateDirectory(_tempRoot);
    }

    public void Dispose()
    {
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    private (TypicaWorkspaceBridge Bridge, WorkspaceStore Store, WorkspaceLayoutState Layout, WorkspaceCommandDispatcher Dispatcher) CreateWorkspace(
        string name,
        Func<bool>? isAppLocked = null)
    {
        var root = Path.Combine(_tempRoot, name);
        var dbPath = Path.Combine(root, "workspace.db");
        var blobsDir = Path.Combine(root, "blobs");
        var bridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir);
        var store = new WorkspaceStore(bridge, isAppLocked: isAppLocked);
        store.BootstrapColdStart();
        var layout = new WorkspaceLayoutState(1280);
        var dispatcher = new WorkspaceCommandDispatcher(store, layout, isAppLocked: isAppLocked);
        return (bridge, store, layout, dispatcher);
    }

    [Fact]
    public async Task ExportMarkdownRawAndJsonFormatsForTextAndBlobItems()
    {
        var (bridge, store, _, _) = CreateWorkspace("formats");
        using var _b = bridge;
        using var _s = store;

        var catalog = CommandPaletteEngine.BuildCatalog();
        Assert.Contains(catalog, entry => entry.Id == "item.export");

        var folder = store.CreateFolder("Research");
        Assert.NotNull(folder);

        var note = store.CreateItem(
            title: "Architecture Spec",
            content: "# Heading\nBody line 1",
            kind: FfiItemKind.Markdown,
            folderId: folder.Id,
            tagNames: ["design", "m22"]);
        Assert.NotNull(note);

        var md = store.ExportSelectedItem(WorkspaceExportFormat.Markdown);
        Assert.EndsWith(".md", md.Filename, StringComparison.OrdinalIgnoreCase);
        Assert.Equal("text/markdown", md.MimeType);
        Assert.NotNull(md.TextPreview);
        Assert.Contains("title: \"Architecture Spec\"", md.TextPreview);
        Assert.Contains("# Heading\nBody line 1", md.TextPreview);
        Assert.Equal(md.TextPreview, Encoding.UTF8.GetString(md.Bytes));

        var raw = await store.ExportSelectedItemAsync(WorkspaceExportFormat.Raw);
        Assert.EndsWith(".md", raw.Filename, StringComparison.OrdinalIgnoreCase);
        Assert.Equal("text/markdown", raw.MimeType);
        Assert.Equal("# Heading\nBody line 1", raw.TextPreview);
        Assert.Equal("# Heading\nBody line 1", Encoding.UTF8.GetString(raw.Bytes));

        var jsonExport = await store.ExportItemAsync(note.Item.Id, WorkspaceExportFormat.Json);
        Assert.EndsWith(".json", jsonExport.Filename, StringComparison.OrdinalIgnoreCase);
        Assert.Equal("application/json", jsonExport.MimeType);
        Assert.NotNull(jsonExport.TextPreview);
        Assert.Equal(jsonExport.TextPreview, Encoding.UTF8.GetString(jsonExport.Bytes));

        using var doc = JsonDocument.Parse(jsonExport.Bytes);
        var root = doc.RootElement;
        Assert.Equal(note.Item.Id, root.GetProperty("id").GetString());
        Assert.Equal("Architecture Spec", root.GetProperty("title").GetString());
        Assert.Equal("# Heading\nBody line 1", root.GetProperty("content_inline").GetString());
        var exportedTags = root.GetProperty("tags").EnumerateArray().Select(e => e.GetString()).ToArray();
        Assert.Equal(["design", "m22"], exportedTags);

        var pngBytes = new byte[] { 0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x01, 0x02 };
        var sha256 = bridge.RegisterLocalBlob("image/png", pngBytes, pinned: true);
        var imageItem = bridge.CreateItemWithBlob(
            new FfiItemCreate(
                Id: null,
                Kind: FfiItemKind.Image,
                Title: "Diagram Snapshot",
                ContentInline: null,
                FolderId: folder.Id,
                TagNames: ["diagram"],
                Pinned: false,
                Encrypt: false),
            sha256,
            "image/png");
        store.RefreshFromStorage();

        var rawBlob = await store.ExportItemAsync(imageItem.Item.Id, WorkspaceExportFormat.Raw);
        Assert.EndsWith(".png", rawBlob.Filename, StringComparison.OrdinalIgnoreCase);
        Assert.Equal("image/png", rawBlob.MimeType);
        Assert.Null(rawBlob.TextPreview);
        Assert.Equal(pngBytes, rawBlob.Bytes);

        var mdBlob = await store.ExportItemAsync(imageItem.Item.Id, WorkspaceExportFormat.Markdown);
        Assert.Equal("text/markdown", mdBlob.MimeType);
        Assert.NotNull(mdBlob.TextPreview);
        Assert.Contains(sha256, mdBlob.TextPreview);
    }

    [Fact]
    public void DispatcherCommitsDirtyDraftBeforeOpeningExportDialogAndAbortsOnConflict()
    {
        var (bridge, store, layout, dispatcher) = CreateWorkspace("dispatch-draft");
        using var _b = bridge;
        using var _s = store;

        Assert.False(dispatcher.Execute("item.export"));
        Assert.False(layout.IsExportDialogOpen);

        var created = store.CreateItem(
            title: "Draft Note",
            content: "Original body",
            kind: FfiItemKind.Markdown);
        Assert.NotNull(created);

        string? requestedItemId = null;
        dispatcher.ExportRequested += id => requestedItemId = id;

        store.UpdateDraft("Committed Title", "Committed body text");
        Assert.True(store.HasUnsavedChanges);

        Assert.True(dispatcher.Execute("item.export"));
        Assert.True(layout.IsExportDialogOpen);
        Assert.Equal(created.Item.Id, requestedItemId);
        Assert.False(store.HasUnsavedChanges);

        var exported = store.ExportSelectedItem(WorkspaceExportFormat.Raw);
        Assert.Equal("Committed body text", exported.TextPreview);
        var exportedMd = store.ExportSelectedItem(WorkspaceExportFormat.Markdown);
        Assert.Contains("title: \"Committed Title\"", exportedMd.TextPreview);
        layout.CloseExportDialog();

        var latestRev = store.SelectedItemDetail!.Item.Revision;
        bridge.PatchItem(created.Item.Id, new FfiItemPatch(
            Title: "External Revision",
            ContentInline: "Remote body",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: latestRev));

        store.UpdateDraft("Conflicting Local Title", "Keep unsaved local draft");
        requestedItemId = null;
        Assert.False(dispatcher.Execute("item.export"));
        Assert.False(layout.IsExportDialogOpen);
        Assert.Null(requestedItemId);
        Assert.NotNull(store.ActiveConflict);
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("Keep unsaved local draft", store.DraftContent);
    }

    [Fact]
    public async Task ExportEnforcesAppLockAndE2eeVaultLockAndAllowsUnlockedVaultExport()
    {
        var appLocked = false;
        var (bridge, store, layout, dispatcher) = CreateWorkspace("locks", () => appLocked);
        using var _b = bridge;
        using var _s = store;

        bridge.SetupVault("vault-export-pass-123");
        store.BootstrapColdStart();

        var vaultFolder = store.CreateFolder("Private Vault", isVault: true);
        Assert.NotNull(vaultFolder);
        var secret = store.CreateItem(
            title: "Vault Blueprint",
            content: "Confidential launch checklist",
            kind: FfiItemKind.Markdown,
            folderId: vaultFolder.Id,
            tagNames: ["secret"],
            encrypt: true);
        Assert.NotNull(secret);
        Assert.Equal(FfiEncryptionMode.E2eeV1, secret.Item.EncryptionMode);

        var unlockedRaw = store.ExportSelectedItem(WorkspaceExportFormat.Raw);
        Assert.Equal("Confidential launch checklist", unlockedRaw.TextPreview);
        var unlockedJson = await store.ExportItemAsync(secret.Item.Id, WorkspaceExportFormat.Json);
        Assert.Contains("Confidential launch checklist", unlockedJson.TextPreview);

        store.UpdateDraft("Vault Blueprint Updated", "Confidential launch checklist v2");
        Assert.True(dispatcher.Execute("item.export"));
        Assert.True(layout.IsExportDialogOpen);
        Assert.False(store.HasUnsavedChanges);
        layout.CloseExportDialog();

        store.LockVault();
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.False(dispatcher.Execute("item.export"));
        Assert.False(layout.IsExportDialogOpen);
        await Assert.ThrowsAsync<FfiException.VaultLocked>(() => store.ExportItemAsync(secret.Item.Id, WorkspaceExportFormat.Markdown));
        Assert.Throws<FfiException.VaultLocked>(() => bridge.ExportItem(secret.Item.Id, WorkspaceExportFormat.Raw));

        Assert.True(store.UnlockVault("vault-export-pass-123"));
        Assert.False(store.IsVaultLockedScreenActive);
        var reunlockedMd = await store.ExportItemAsync(secret.Item.Id, WorkspaceExportFormat.Markdown);
        Assert.Contains("Confidential launch checklist v2", reunlockedMd.TextPreview);

        appLocked = true;
        Assert.True(store.IsAppLocked);
        Assert.False(dispatcher.Execute("item.export"));
        Assert.False(layout.IsExportDialogOpen);
        Assert.Throws<FfiException.Auth>(() => store.ExportItem(secret.Item.Id, WorkspaceExportFormat.Markdown));
        Assert.Throws<FfiException.Auth>(() => store.ExportSelectedItem(WorkspaceExportFormat.Json));
        await Assert.ThrowsAsync<FfiException.Auth>(() => store.ExportItemAsync(secret.Item.Id, WorkspaceExportFormat.Raw));

        appLocked = false;
        var plainNote = store.CreateItem("Plain Note", "Open content", FfiItemKind.Plaintext);
        Assert.NotNull(plainNote);

        var securityDir = Path.Combine(_tempRoot, "security-lock");
        var securityLocations = TypicaWorkspaceBridge.DefaultStorageLocations(securityDir);
        using var secBridge = TypicaWorkspaceBridge.Open(securityLocations);
        using var secStore = new WorkspaceStore(secBridge);
        var coordinator = new WorkspaceSecurityCoordinator(
            secBridge,
            secStore,
            recoveryStateStore: new FileVaultRecoveryStore(securityLocations.ConfigDirectory));
        coordinator.BootstrapColdStartGated();
        var secNote = secStore.CreateItem("PIN Protected Note", "Hidden when locked", FfiItemKind.Markdown);
        Assert.NotNull(secNote);
        coordinator.SetLocalPin("2468");
        coordinator.LockWorkspace(LockReason.UserInitiated);
        Assert.True(coordinator.IsAppLocked);
        Assert.True(secStore.IsAppLocked);
        Assert.Throws<FfiException.Auth>(() => secStore.ExportItem(secNote.Item.Id, WorkspaceExportFormat.Markdown));
        await Assert.ThrowsAsync<FfiException.Auth>(() => secStore.ExportSelectedItemAsync(WorkspaceExportFormat.Raw));
    }

    [Fact]
    public async Task PendingRemoteKeymapApprovalBlocksItemExportUntilApprovedOrRejected()
    {
        using var server = new MockSyncHttpAndWsServer("pat_export_keymap_gate");
        var root = Path.Combine(_tempRoot, "keymap-export-gate");
        var dbPath = Path.Combine(root, "workspace.db");
        var blobsDir = Path.Combine(root, "blobs");

        using var bridge = TypicaWorkspaceBridge.Open(dbPath, blobsDir);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        using var store = new WorkspaceStore(bridge, syncCoordinator);
        store.BootstrapColdStart();
        var layout = new WorkspaceLayoutState(1280);
        var dispatcher = new WorkspaceCommandDispatcher(store, layout);

        var note = store.CreateItem("Exportable Note", "Keymap gated body", FfiItemKind.Markdown);
        Assert.NotNull(note);

        var keymapDispatched = new List<string>();
        var executor = new TypicaEditingCommandExecutor(cmd =>
        {
            keymapDispatched.Add(cmd);
            dispatcher.Execute(cmd);
        });
        var buffer = new TestableTextBuffer(string.Empty);
        using var controller = new TypicaKeymapController(
            FfiKeymapMode.Default,
            new TsfImeCoordinator(new NoOpTsfInputMethodSwitcher()));
        controller.BindToStore(store);

        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_export_keymap_gate", "win-export-gate"));

        const string unapprovedRemoteExport =
            "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+e\",\"command\":\"item.export\"}],\"presets\":{}}";
        server.SetConfigEntry(WorkspaceStore.KeymapOverridesConfigKey, unapprovedRemoteExport, revision: 1, updatedAt: 1000);
        await store.RefreshKeymapConfigAsync();

        Assert.NotNull(store.PendingRemoteKeymapOverrides);
        Assert.Equal(new[] { "item.export" }, store.PendingRemoteKeymapOverrides.SensitiveCommands);

        var blockedKeyOutcome = executor.HandleKey(new KeyInputEvent("e", Ctrl: true, Alt: true), controller, buffer);
        Assert.DoesNotContain("item.export", blockedKeyOutcome.Commands);
        Assert.DoesNotContain("item.export", keymapDispatched);

        Assert.False(dispatcher.Execute("item.export"));
        Assert.False(layout.IsExportDialogOpen);
        Assert.Contains("item.export", store.LastError);

        var approved = store.ApprovePendingRemoteKeymapOverrides();
        Assert.NotNull(approved);
        Assert.Null(store.PendingRemoteKeymapOverrides);
        Assert.True(store.IsActiveKeymapOverridesLocallyApproved);

        var approvedKeyOutcome = executor.HandleKey(new KeyInputEvent("e", Ctrl: true, Alt: true), controller, buffer);
        Assert.Contains("item.export", approvedKeyOutcome.Commands);
        Assert.Contains("item.export", keymapDispatched);
        Assert.True(layout.IsExportDialogOpen);
        layout.CloseExportDialog();

        const string pendingDeleteOverride =
            "{\"version\":1,\"imeAutoSwitch\":true,\"disabled\":[],\"global\":[{\"keys\":\"Ctrl+Alt+d\",\"command\":\"item.delete\"}],\"presets\":{}}";
        server.SetConfigEntry(WorkspaceStore.KeymapOverridesConfigKey, pendingDeleteOverride, revision: 2, updatedAt: 2000);
        await store.RefreshKeymapConfigAsync();
        Assert.NotNull(store.PendingRemoteKeymapOverrides);
        Assert.False(dispatcher.Execute("item.export"));
        Assert.False(layout.IsExportDialogOpen);

        var rejected = store.RejectPendingRemoteKeymapOverrides();
        Assert.NotNull(rejected);
        Assert.Null(store.PendingRemoteKeymapOverrides);
        Assert.True(dispatcher.Execute("item.export"));
        Assert.True(layout.IsExportDialogOpen);
    }
}

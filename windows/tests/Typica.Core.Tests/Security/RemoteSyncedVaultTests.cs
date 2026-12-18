using System.Net;
using System.Text.Json;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Xunit;

namespace Typica.Core.Tests.Security;

public sealed class RemoteSyncedVaultTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly StorageLocations _locations;

    public RemoteSyncedVaultTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-remote-vault-{Guid.NewGuid():N}");
        _locations = TypicaWorkspaceBridge.DefaultStorageLocations(_tempRoot);
    }

    public void Dispose()
    {
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    [Fact]
    public async Task PutVaultSetupAsyncEnforcesOverwriteForRekeyedRevisionsAndSerializesWireSchema()
    {
        using var server = new MockSyncHttpAndWsServer("pat_setup_wire");
        using var transport = new HttpClientAuthTransport();
        var authClient = new TypicaAuthApiClient(transport);

        var revWithInline = new RekeyedRemoteRevision(
            Id: "rev_1",
            ItemId: "item_1",
            Revision: 1,
            EncryptionMetaJson: "{\"v\":1,\"alg\":\"XChaCha20-Poly1305\",\"key_id\":\"vk_2\",\"wrapped_dek\":\"w1\"}",
            ContentInline: "reencrypted-inline-ciphertext");
        var revWithoutInline = new RekeyedRemoteRevision(
            Id: "rev_2",
            ItemId: "item_1",
            Revision: 2,
            EncryptionMetaJson: "{\"v\":1,\"alg\":\"XChaCha20-Poly1305\",\"key_id\":\"vk_2\",\"wrapped_dek\":\"w2\"}");

        await Assert.ThrowsAsync<ArgumentException>(() =>
            authClient.PutVaultSetupAsync(
                server.BaseUrl,
                "pat_setup_wire",
                "salt_next",
                "check_next",
                overwrite: false,
                rekeyedRevisions: [revWithInline]));

        var response = await authClient.PutVaultSetupAsync(
            server.BaseUrl,
            "pat_setup_wire",
            "salt_next",
            "check_next",
            overwrite: true,
            rekeyedRevisions: [revWithInline, revWithoutInline]);

        Assert.True(response.Configured);
        Assert.Equal("salt_next", response.VaultKdfSalt);
        Assert.Equal("check_next", response.VaultKeyCheck);
        Assert.NotNull(response.UpdatedAt);
        Assert.Equal(0L, response.RekeyedRevisions);

        var recorded = Assert.Single(server.RecordedHttpRequests());
        Assert.Equal("PUT", recorded.Method);
        Assert.Equal("/v1/auth/vault/setup", recorded.Path);

        using var doc = JsonDocument.Parse(recorded.Body);
        var root = doc.RootElement;
        Assert.Equal("salt_next", root.GetProperty("vault_kdf_salt").GetString());
        Assert.Equal("check_next", root.GetProperty("vault_key_check").GetString());
        Assert.True(root.GetProperty("overwrite").GetBoolean());

        var sentRevs = root.GetProperty("rekeyed_revisions");
        Assert.Equal(2, sentRevs.GetArrayLength());

        var first = sentRevs[0];
        Assert.Equal("rev_1", first.GetProperty("id").GetString());
        Assert.Equal("item_1", first.GetProperty("item_id").GetString());
        Assert.Equal(1L, first.GetProperty("revision").GetInt64());
        Assert.Equal(revWithInline.EncryptionMetaJson, first.GetProperty("encryption_meta_json").GetString());
        Assert.Equal("reencrypted-inline-ciphertext", first.GetProperty("content_inline").GetString());

        var second = sentRevs[1];
        Assert.Equal("rev_2", second.GetProperty("id").GetString());
        Assert.Equal(2L, second.GetProperty("revision").GetInt64());
        Assert.False(second.TryGetProperty("content_inline", out _));
    }

    [Fact]
    public void UnlockVaultWithRecoveryKeySupportsMnemonicAndBase32AndRejectsInvalidOrLocked()
    {
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        var store = new WorkspaceStore(bridge);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("unlock-recovery-pass-1");
        coordinator.SetLocalPin("2468", "2468");
        store.BootstrapColdStart();

        var created = store.CreateItem(
            title: "Recovery Unlock Secret",
            content: "Top secret recovery body",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);

        store.UpdateDraft("Sealed Before Recovery Unlock", "Draft body sealed");
        Assert.True(store.HasUnsavedChanges);

        coordinator.LockVault();
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.True(coordinator.HasSealedPendingDraft);
        Assert.False(coordinator.UnlockVaultWithRecoveryKey("not a valid recovery key"));
        Assert.False(coordinator.UnlockVaultWithRecoveryKey("   "));
        Assert.False(coordinator.IsVaultUnlocked);

        Assert.True(coordinator.UnlockVaultWithRecoveryKey(setup.RecoveryKeyMnemonic));
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.False(coordinator.HasSealedPendingDraft);
        Assert.Equal("Sealed Before Recovery Unlock", store.DraftTitle);
        Assert.Equal("Draft body sealed", store.DraftContent);
        var unlockedDetail = bridge.GetItem(created.Item.Id);
        Assert.NotNull(unlockedDetail);
        Assert.False(unlockedDetail.Item.DecryptionLocked);
        Assert.Equal("Top secret recovery body", unlockedDetail.Item.ContentInline);

        coordinator.LockApp();
        Assert.True(coordinator.IsAppLocked);
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.False(coordinator.UnlockVaultWithRecoveryKey(setup.RecoveryKeyBase32));
        Assert.False(coordinator.IsVaultUnlocked);

        Assert.True(coordinator.VerifyPinAndUnlock("2468"));
        Assert.False(coordinator.IsAppLocked);
        Assert.False(coordinator.IsVaultUnlocked);

        Assert.True(coordinator.UnlockVaultWithRecoveryKey(setup.RecoveryKeyBase32));
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.Equal("Sealed Before Recovery Unlock", store.DraftTitle);
        Assert.Equal("Draft body sealed", store.DraftContent);
    }

    [Fact]
    public async Task RecoverVaultWithRemoteSyncAsyncSyncsCleanlyRekeysRevisionsPushesAndAllowsFreshClientRestore()
    {
        using var server = new MockSyncHttpAndWsServer("pat_rotate_ok");
        var secretStore = new InMemorySecretStore();
        var helloProvider = new StubWindowsHelloProvider(WindowsHelloAvailability.Available);
        var envelopeStore = new InMemoryVaultEnvelopeStore();

        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            secretStore: secretStore,
            windowsHelloProvider: helloProvider,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory),
            envelopeStore: envelopeStore);

        var setup = coordinator.SetupVault("old-vault-pass-1");
        server.SetVaultParams(true, setup.VaultKdfSalt, setup.VaultKeyCheck);
        store.BootstrapColdStart();
        await coordinator.SaveProtectedVaultPassphraseAsync("old-vault-pass-1");
        Assert.Equal("old-vault-pass-1", secretStore.ReadString(SecretAccountKeys.VaultPassphrase));

        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_rotate_ok", "win-rotate-1"));

        var created = store.CreateItem(
            title: "Synced Vault Title v1",
            content: "Synced Vault Body v1",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);
        var itemId = created.Item.Id;

        var firstSync = await syncCoordinator.TriggerSyncAsync();
        Assert.Equal(0UL, firstSync.OutboxPending);

        var updated = bridge.PatchItem(
            itemId,
            new FfiItemPatch(
                Title: "Synced Vault Title v2",
                ContentInline: "Synced Vault Body v2",
                ClearContent: false,
                FolderId: null,
                ClearFolder: false,
                Pinned: null,
                Archived: null,
                TagNames: null,
                BaseRevision: created.Item.Revision));
        Assert.Equal(2UL, updated.Item.Revision);

        var secondSync = await syncCoordinator.TriggerSyncAsync();
        Assert.Equal(0UL, secondSync.OutboxPending);
        Assert.Equal(2, server.RevisionsForItem(itemId).Count);

        var oldVmk = E2eeVaultCrypto.DeriveVaultMasterKey("old-vault-pass-1", setup.VaultKdfSalt);
        var conflictId = "01JVAULTCONFLICT000000099";
        var conflictSourceEnc = E2eeVaultCrypto.EncryptInlineItem(
            oldVmk,
            "vk_1",
            itemId,
            "Conflict Title",
            "Conflict Body");
        var conflictMeta = conflictSourceEnc.EncryptionMeta with { SourceItemId = itemId };
        envelopeStore.UpsertItem(new VaultEnvelopeItem(
            conflictId,
            FfiEncryptionMode.E2eeV1,
            conflictSourceEnc.ContentInline,
            conflictMeta,
            Revision: 1,
            DeletedAt: null));

        store.SelectItem(itemId);
        store.UpdateDraft("Unsaved Draft Across Remote Rotation", "Draft body preserved across rotation");
        Assert.True(store.HasUnsavedChanges);

        var rotation = await coordinator.RecoverVaultWithRemoteSyncAsync(
            setup.RecoveryKeyMnemonic,
            "new-vault-pass-2");

        Assert.True(rotation.SyncedRemote);
        Assert.False(rotation.IncompleteRemoteRotation);
        Assert.Equal(0UL, rotation.PendingOutbox);
        Assert.True(rotation.RekeyedItems >= 1);
        Assert.Equal(2UL, rotation.RekeyedRevisionsCount);
        Assert.Equal(24, rotation.RecoveryKeyMnemonic.Split(' ').Length);
        Assert.False(string.IsNullOrWhiteSpace(rotation.RecoveryKeyBase32));
        Assert.False(coordinator.HasIncompleteRemoteRotation);
        Assert.Null(coordinator.IncompleteRotationWarning);
        Assert.NotNull(coordinator.PendingRecoverySetup);
        Assert.Equal(rotation.RecoveryKeyMnemonic, coordinator.PendingRecoverySetup.RecoveryKeyMnemonic);
        Assert.Equal(rotation.RecoveryKeyBase32, coordinator.PendingRecoverySetup.RecoveryKeyBase32);
        Assert.Equal(rotation, coordinator.LastVaultRotationResult);
        Assert.Null(secretStore.ReadString(SecretAccountKeys.VaultPassphrase));

        Assert.Equal("Unsaved Draft Across Remote Rotation", store.DraftTitle);
        Assert.Equal("Draft body preserved across rotation", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);

        var serverVaultParams = server.CurrentVaultParams();
        Assert.True(serverVaultParams.Configured);
        Assert.Equal(rotation.VaultKdfSalt, serverVaultParams.VaultKdfSalt);
        Assert.Equal(rotation.VaultKeyCheck, serverVaultParams.VaultKeyCheck);

        var putReq = Assert.Single(
            server.RecordedHttpRequests(),
            r => r.Method == "PUT" && r.Path == "/v1/auth/vault/setup");
        using var putDoc = JsonDocument.Parse(putReq.Body);
        Assert.True(putDoc.RootElement.GetProperty("overwrite").GetBoolean());
        var rekeyedRevs = putDoc.RootElement.GetProperty("rekeyed_revisions");
        Assert.Equal(2, rekeyedRevs.GetArrayLength());

        var newVmk = E2eeVaultCrypto.DeriveVaultMasterKey("new-vault-pass-2", rotation.VaultKdfSalt);
        var envConflict = envelopeStore.GetItem(conflictId);
        Assert.NotNull(envConflict);
        Assert.Null(envConflict.EncryptionMeta.SourceItemId);
        var decConflict = E2eeVaultCrypto.DecryptInlineItem(
            newVmk,
            conflictId,
            envConflict.ContentInline,
            envConflict.EncryptionMeta);
        Assert.Equal("Conflict Title", decConflict.Title);
        Assert.Equal("Conflict Body", decConflict.ContentInline);

        coordinator.LockVault();
        Assert.False(coordinator.UnlockVaultWithPassphrase("old-vault-pass-1"));
        Assert.False(coordinator.UnlockVaultWithRecoveryKey(setup.RecoveryKeyMnemonic));
        Assert.True(coordinator.UnlockVaultWithPassphrase("new-vault-pass-2"));

        var freshRoot = Path.Combine(_tempRoot, "fresh-device");
        var freshLocations = TypicaWorkspaceBridge.DefaultStorageLocations(freshRoot);
        using var freshBridge = TypicaWorkspaceBridge.Open(freshLocations);
        freshBridge.ImportVaultParams(serverVaultParams.VaultKdfSalt!, serverVaultParams.VaultKeyCheck!);
        await using var freshSync = new SyncHubCoordinator(freshBridge);
        var freshStore = new WorkspaceStore(freshBridge, freshSync);
        freshStore.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_rotate_ok", "win-rotate-2"));

        var pulledReport = await freshSync.TriggerSyncAsync();
        Assert.Equal(0UL, pulledReport.OutboxPending);

        var freshCoordinator = new WorkspaceSecurityCoordinator(freshBridge, workspaceStore: freshStore);
        Assert.False(freshCoordinator.UnlockVaultWithPassphrase("old-vault-pass-1"));
        Assert.True(freshCoordinator.UnlockVaultWithPassphrase("new-vault-pass-2"));

        var syncedDetail = freshBridge.GetItem(itemId);
        Assert.NotNull(syncedDetail);
        Assert.False(syncedDetail.Item.DecryptionLocked);
        Assert.Equal("Synced Vault Title v2", syncedDetail.Item.Title);
        Assert.Equal("Synced Vault Body v2", syncedDetail.Item.ContentInline);

        var rev1Data = server.RevisionsForItem(itemId).First(r => r.Revision == 1);
        Assert.NotNull(rev1Data.EncryptionMetaJson);
        var rev1Meta = JsonSerializer.Deserialize<VaultEncryptionMeta>(rev1Data.EncryptionMetaJson)!;
        var decRev1 = E2eeVaultCrypto.DecryptInlineItem(newVmk, itemId, rev1Data.ContentInline, rev1Meta);
        Assert.Equal("Synced Vault Title v1", decRev1.Title);
        Assert.Equal("Synced Vault Body v1", decRev1.ContentInline);
    }

    [Fact]
    public async Task RecoverVaultWithRemoteSyncAsyncRejectsParamMismatchAndDirtyConflictWithoutMutation()
    {
        using var server = new MockSyncHttpAndWsServer("pat_pre_checks");
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("mismatch-pass-1");
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_pre_checks", "win-pre-1"));

        var mismatchSalt = E2eeVaultCrypto.GenerateVaultSalt();
        var mismatchVmk = E2eeVaultCrypto.DeriveVaultMasterKey("other-device-pass", mismatchSalt);
        server.SetVaultParams(true, mismatchSalt, E2eeVaultCrypto.CreateVaultKeyCheck(mismatchVmk));

        await Assert.ThrowsAnyAsync<Exception>(() =>
            coordinator.RecoverVaultWithRemoteSyncAsync(setup.RecoveryKeyMnemonic, "new-pass-never-applied"));
        Assert.DoesNotContain(
            server.RecordedHttpRequests(),
            r => r.Method == "PUT" && r.Path == "/v1/auth/vault/setup");

        coordinator.LockVault();
        Assert.True(coordinator.UnlockVaultWithPassphrase("mismatch-pass-1"));

        server.SetVaultParams(true, setup.VaultKdfSalt, setup.VaultKeyCheck);
        var created = store.CreateItem(
            title: "Dirty Conflict Item",
            content: "Unsynced dirty change",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);
        server.FailNextPushWithConflict(created.Item.Id, "revision_mismatch");

        await Assert.ThrowsAnyAsync<Exception>(() =>
            coordinator.RecoverVaultWithRemoteSyncAsync(setup.RecoveryKeyBase32, "new-pass-never-applied"));
        Assert.DoesNotContain(
            server.RecordedHttpRequests(),
            r => r.Method == "PUT" && r.Path == "/v1/auth/vault/setup");

        coordinator.LockVault();
        Assert.True(coordinator.UnlockVaultWithPassphrase("mismatch-pass-1"));
        Assert.False(coordinator.UnlockVaultWithPassphrase("new-pass-never-applied"));
    }

    [Fact]
    public async Task RecoverVaultWithRemoteSyncAsyncPreservesNewRecoveryKeyAndGuidanceOnIncompletePushThenRecoversOnSyncRetry()
    {
        using var server = new MockSyncHttpAndWsServer("pat_incomplete_push");
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("incomplete-old-pass");
        server.SetVaultParams(true, setup.VaultKdfSalt, setup.VaultKeyCheck);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_incomplete_push", "win-inc-1"));

        var created = store.CreateItem(
            title: "Incomplete Push Note",
            content: "Must survive failed rekey push",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);
        var initialSync = await syncCoordinator.TriggerSyncAsync();
        Assert.Equal(0UL, initialSync.OutboxPending);

        server.EnqueuePushHttpResponse(503, "{\"error\":\"upstream service unavailable\"}");

        var rotation = await coordinator.RecoverVaultWithRemoteSyncAsync(
            setup.RecoveryKeyMnemonic,
            "incomplete-new-pass");

        Assert.False(rotation.SyncedRemote);
        Assert.True(rotation.IncompleteRemoteRotation);
        Assert.True(rotation.PendingOutbox >= 1);
        Assert.False(string.IsNullOrWhiteSpace(rotation.PushError));

        Assert.True(coordinator.HasIncompleteRemoteRotation);
        Assert.False(string.IsNullOrWhiteSpace(coordinator.IncompleteRotationWarning));
        Assert.NotNull(coordinator.PendingRecoverySetup);
        Assert.Equal(rotation.RecoveryKeyMnemonic, coordinator.PendingRecoverySetup.RecoveryKeyMnemonic);
        Assert.Equal(rotation.RecoveryKeyBase32, coordinator.PendingRecoverySetup.RecoveryKeyBase32);

        coordinator.AcknowledgeRecoveryKeySaved();
        Assert.Null(coordinator.PendingRecoverySetup);
        Assert.True(coordinator.HasIncompleteRemoteRotation);
        Assert.False(string.IsNullOrWhiteSpace(coordinator.IncompleteRotationWarning));

        await Task.Delay(250);
        var retryReport = await coordinator.SyncIncompleteVaultRotationAsync();
        for (var attempt = 1; attempt < 10 && (retryReport.OutboxPending != 0 || retryReport.PushedAcked < 1); attempt++)
        {
            await Task.Delay(250);
            retryReport = await coordinator.SyncIncompleteVaultRotationAsync();
        }
        Assert.Equal(0UL, retryReport.OutboxPending);
        Assert.True(retryReport.PushedAcked >= 1);
        Assert.False(coordinator.HasIncompleteRemoteRotation);
        Assert.Null(coordinator.IncompleteRotationWarning);
        Assert.Equal(0UL, store.OutboxPendingCount);

        var secondDeviceRoot = Path.Combine(_tempRoot, "second-device");
        var secondLocations = TypicaWorkspaceBridge.DefaultStorageLocations(secondDeviceRoot);
        using var secondBridge = TypicaWorkspaceBridge.Open(secondLocations);
        var serverParams = server.CurrentVaultParams();
        secondBridge.ImportVaultParams(serverParams.VaultKdfSalt!, serverParams.VaultKeyCheck!);
        await using var secondSync = new SyncHubCoordinator(secondBridge);
        var secondStore = new WorkspaceStore(secondBridge, secondSync);
        secondStore.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_incomplete_push", "win-inc-2"));
        await secondSync.TriggerSyncAsync();

        Assert.False(secondBridge.UnlockVault("incomplete-old-pass"));
        Assert.True(secondBridge.UnlockVault("incomplete-new-pass"));
        var detail = secondBridge.GetItem(created.Item.Id);
        Assert.NotNull(detail);
        Assert.Equal("Incomplete Push Note", detail.Item.Title);
        Assert.Equal("Must survive failed rekey push", detail.Item.ContentInline);

        coordinator.LockVault();
        Assert.True(coordinator.UnlockVaultWithRecoveryKey(rotation.RecoveryKeyBase32));
    }

    [Fact]
    public async Task RecoverVaultWithRemoteSyncAsyncHonorsConcurrentLockVaultViaLockEpoch()
    {
        using var server = new MockSyncHttpAndWsServer("pat_lock_vault_epoch");
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("epoch-vault-old");
        server.SetVaultParams(true, setup.VaultKdfSalt, setup.VaultKeyCheck);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_lock_vault_epoch", "win-epoch-v"));

        var created = store.CreateItem(
            title: "Concurrent LockVault Note",
            content: "Secret locked concurrently",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);
        await syncCoordinator.TriggerSyncAsync();

        store.SelectItem(created.Item.Id);
        store.UpdateDraft("Concurrent Dirty Title", "Concurrent Dirty Content");
        Assert.True(store.HasUnsavedChanges);

        var putArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var putRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetRequestGate("PUT /v1/auth/vault/setup", putArrival, putRelease);

        var rotateTask = coordinator.RecoverVaultWithRemoteSyncAsync(
            setup.RecoveryKeyMnemonic,
            "epoch-vault-new");
        await putArrival.Task.WaitAsync(TimeSpan.FromSeconds(15));

        coordinator.LockVault();
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.True(coordinator.HasSealedPendingDraft);

        putRelease.TrySetResult();
        var outcome = await rotateTask;

        Assert.False(coordinator.IsAppLocked);
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.False(store.VaultUnlocked);
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.Equal(string.Empty, store.DraftTitle);
        Assert.True(coordinator.HasSealedPendingDraft);

        var lockedDetail = bridge.GetItem(created.Item.Id);
        Assert.NotNull(lockedDetail);
        Assert.True(lockedDetail.Item.DecryptionLocked);
        Assert.Null(lockedDetail.Item.ContentInline);

        Assert.Null(coordinator.PendingRecoverySetup);
        Assert.Null(coordinator.LastVaultRotationResult);

        Assert.False(coordinator.UnlockVaultWithPassphrase("epoch-vault-old"));
        Assert.True(coordinator.UnlockVaultWithPassphrase("epoch-vault-new"));
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.False(coordinator.HasSealedPendingDraft);
        Assert.Equal("Concurrent Dirty Title", store.DraftTitle);
        Assert.Equal("Concurrent Dirty Content", store.DraftContent);
        Assert.NotNull(coordinator.PendingRecoverySetup);
        Assert.Equal(outcome.RecoveryKeyMnemonic, coordinator.PendingRecoverySetup.RecoveryKeyMnemonic);
        Assert.Equal(outcome.RecoveryKeyBase32, coordinator.PendingRecoverySetup.RecoveryKeyBase32);
        Assert.Equal(outcome, coordinator.LastVaultRotationResult);
    }

    [Fact]
    public async Task RecoverVaultWithRemoteSyncAsyncHonorsConcurrentLockAppAndDefersRecoveryMaterial()
    {
        using var server = new MockSyncHttpAndWsServer("pat_lock_app_epoch");
        var secretStore = new InMemorySecretStore();
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            secretStore: secretStore,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        coordinator.SetLocalPin("1357", "1357");
        var setup = coordinator.SetupVault("epoch-app-old");
        server.SetVaultParams(true, setup.VaultKdfSalt, setup.VaultKeyCheck);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_lock_app_epoch", "win-epoch-a"));

        var created = store.CreateItem(
            title: "Concurrent LockApp Note",
            content: "Secret while app locked",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);
        await syncCoordinator.TriggerSyncAsync();

        var putArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var putRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetRequestGate("PUT /v1/auth/vault/setup", putArrival, putRelease);

        var rotateTask = coordinator.RecoverVaultWithRemoteSyncAsync(
            setup.RecoveryKeyMnemonic,
            "epoch-app-new");
        await putArrival.Task.WaitAsync(TimeSpan.FromSeconds(15));

        coordinator.LockApp();
        Assert.True(coordinator.IsAppLocked);
        Assert.False(coordinator.IsVaultUnlocked);

        putRelease.TrySetResult();
        var outcome = await rotateTask;

        Assert.True(coordinator.IsAppLocked);
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.False(store.VaultUnlocked);
        Assert.Null(coordinator.PendingRecoverySetup);
        Assert.Null(coordinator.LastVaultRotationResult);
        Assert.False(coordinator.HasIncompleteRemoteRotation);

        var lockedDetail = bridge.GetItem(created.Item.Id);
        Assert.NotNull(lockedDetail);
        Assert.True(lockedDetail.Item.DecryptionLocked);
        Assert.Null(lockedDetail.Item.ContentInline);

        Assert.True(coordinator.VerifyPinAndUnlock("1357"));
        Assert.False(coordinator.IsAppLocked);
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.True(store.IsVaultLockedScreenActive);

        Assert.Null(coordinator.PendingRecoverySetup);
        Assert.Null(coordinator.LastVaultRotationResult);

        Assert.True(coordinator.UnlockVaultWithRecoveryKey(outcome.RecoveryKeyBase32));
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.NotNull(coordinator.PendingRecoverySetup);
        Assert.Equal(outcome.RecoveryKeyMnemonic, coordinator.PendingRecoverySetup.RecoveryKeyMnemonic);
        Assert.Equal(outcome.RecoveryKeyBase32, coordinator.PendingRecoverySetup.RecoveryKeyBase32);
        Assert.Equal(outcome, coordinator.LastVaultRotationResult);
        var unlockedDetail = bridge.GetItem(created.Item.Id);
        Assert.NotNull(unlockedDetail);
        Assert.False(unlockedDetail.Item.DecryptionLocked);
        Assert.Equal("Secret while app locked", unlockedDetail.Item.ContentInline);
    }

    [Fact]
    public async Task RecoverVaultWithRemoteSyncAsyncDoesNotRestoreConsumedDraftAfterMidFlightUnlock()
    {
        using var server = new MockSyncHttpAndWsServer("pat_consumed_draft");
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("consumed-draft-old");
        server.SetVaultParams(true, setup.VaultKdfSalt, setup.VaultKeyCheck);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_consumed_draft", "win-consumed-draft"));

        var created = store.CreateItem(
            title: "Consumed Draft Note",
            content: "Initial body",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);
        await syncCoordinator.TriggerSyncAsync();

        store.SelectItem(created.Item.Id);
        store.UpdateDraft("Stale Sealed Title", "Stale Sealed Content");
        Assert.True(store.HasUnsavedChanges);

        coordinator.LockVault();
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.True(coordinator.HasSealedPendingDraft);

        var putArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var putRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetRequestGate("PUT /v1/auth/vault/setup", putArrival, putRelease);

        var rotateTask = coordinator.RecoverVaultWithRemoteSyncAsync(
            setup.RecoveryKeyMnemonic,
            "consumed-draft-new");
        await putArrival.Task.WaitAsync(TimeSpan.FromSeconds(15));

        Assert.True(coordinator.UnlockVaultWithPassphrase("consumed-draft-old"));
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.False(coordinator.HasSealedPendingDraft);
        Assert.Equal("Stale Sealed Title", store.DraftTitle);
        Assert.Equal("Stale Sealed Content", store.DraftContent);

        store.UpdateDraft("Live Edited Title", "Live Edited Content");
        Assert.True(store.HasUnsavedChanges);

        putRelease.TrySetResult();
        var outcome = await rotateTask;

        Assert.True(outcome.SyncedRemote);
        Assert.False(outcome.IncompleteRemoteRotation);
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.False(coordinator.HasSealedPendingDraft);
        Assert.Null(coordinator.PrivacyVault.ConsumeUnsealedPendingDraft());
        Assert.Equal("Live Edited Title", store.DraftTitle);
        Assert.Equal("Live Edited Content", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("Live Edited Title", coordinator.DraftTitle);
        Assert.Equal("Live Edited Content", coordinator.DraftContent);

        coordinator.LockVault();
        Assert.True(coordinator.HasSealedPendingDraft);
        Assert.False(coordinator.UnlockVaultWithPassphrase("consumed-draft-old"));
        Assert.True(coordinator.UnlockVaultWithPassphrase("consumed-draft-new"));
        Assert.False(coordinator.HasSealedPendingDraft);
        Assert.Equal("Live Edited Title", store.DraftTitle);
        Assert.Equal("Live Edited Content", store.DraftContent);
    }

    [Fact]
    public async Task RecoverVaultWithRemoteSyncAsyncPreservesMidFlightLiveDraftBeforeReapplyingConcurrentLock()
    {
        using var server = new MockSyncHttpAndWsServer("pat_midflight_relock_draft");
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("midflight-relock-old");
        server.SetVaultParams(true, setup.VaultKdfSalt, setup.VaultKeyCheck);
        store.BootstrapColdStart();
        store.ConfigureSync(new WorkspaceSyncConfiguration(server.BaseUrl, "pat_midflight_relock_draft", "win-relock-draft"));

        var created = store.CreateItem(
            title: "Mid-Flight Relock Note",
            content: "Initial body",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);
        await syncCoordinator.TriggerSyncAsync();

        store.SelectItem(created.Item.Id);

        var putArrival = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var putRelease = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        server.SetRequestGate("PUT /v1/auth/vault/setup", putArrival, putRelease);

        var rotateTask = coordinator.RecoverVaultWithRemoteSyncAsync(
            setup.RecoveryKeyMnemonic,
            "midflight-relock-new");
        await putArrival.Task.WaitAsync(TimeSpan.FromSeconds(15));

        coordinator.LockVault();
        Assert.False(coordinator.IsVaultUnlocked);

        Assert.True(coordinator.UnlockVaultWithPassphrase("midflight-relock-old"));
        Assert.True(coordinator.IsVaultUnlocked);

        store.UpdateDraft("Mid-Flight Live Title", "Mid-Flight Live Content");
        Assert.True(store.HasUnsavedChanges);

        putRelease.TrySetResult();
        var outcome = await rotateTask;

        Assert.False(coordinator.IsAppLocked);
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.False(store.VaultUnlocked);
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.Equal(string.Empty, store.DraftTitle);
        Assert.True(coordinator.HasSealedPendingDraft);
        Assert.Null(coordinator.PendingRecoverySetup);
        Assert.Null(coordinator.LastVaultRotationResult);

        Assert.False(coordinator.UnlockVaultWithPassphrase("midflight-relock-old"));
        Assert.True(coordinator.UnlockVaultWithPassphrase("midflight-relock-new"));
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.False(coordinator.HasSealedPendingDraft);
        Assert.Equal("Mid-Flight Live Title", store.DraftTitle);
        Assert.Equal("Mid-Flight Live Content", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);
        Assert.NotNull(coordinator.PendingRecoverySetup);
        Assert.Equal(outcome.RecoveryKeyMnemonic, coordinator.PendingRecoverySetup.RecoveryKeyMnemonic);
        Assert.Equal(outcome.RecoveryKeyBase32, coordinator.PendingRecoverySetup.RecoveryKeyBase32);
        Assert.Equal(outcome, coordinator.LastVaultRotationResult);
    }

    [Fact]
    public async Task RecoverVaultWithRemoteSyncAsyncFallsBackToLocalWhenSyncNotConfiguredOrAfterLogout()
    {
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        await using var syncCoordinator = new SyncHubCoordinator(bridge);
        var store = new WorkspaceStore(bridge, syncCoordinator);
        using var server = new MockSyncHttpAndWsServer("pat_logout_fallback");
        using var authTransport = new LocalLoopbackLogoutTransport();
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            authClient: new TypicaAuthApiClient(authTransport),
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("local-fallback-pass-1");
        store.BootstrapColdStart();

        var created = store.CreateItem(
            title: "Offline Fallback Note",
            content: "Offline rotation body",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);

        var localResult = await coordinator.RecoverVaultWithRemoteSyncAsync(
            setup.RecoveryKeyMnemonic,
            "local-fallback-pass-2");

        Assert.False(localResult.SyncedRemote);
        Assert.False(localResult.IncompleteRemoteRotation);
        Assert.Equal(0UL, localResult.PendingOutbox);

        coordinator.LockVault();
        Assert.False(coordinator.UnlockVaultWithPassphrase("local-fallback-pass-1"));
        Assert.True(coordinator.UnlockVaultWithPassphrase("local-fallback-pass-2"));

        await coordinator.LoginWithPasswordAsync("https://notes.example.com", "nervouna", "pw12345678");
        Assert.True(coordinator.IsSignedIn);
        await coordinator.LogoutAsync();
        Assert.False(coordinator.IsSignedIn);

        var afterLogout = await coordinator.RecoverVaultWithRemoteSyncAsync(
            localResult.RecoveryKeyBase32,
            "local-fallback-pass-3");

        Assert.False(afterLogout.SyncedRemote);
        Assert.False(afterLogout.IncompleteRemoteRotation);
        coordinator.LockVault();
        Assert.False(coordinator.UnlockVaultWithPassphrase("local-fallback-pass-2"));
        Assert.True(coordinator.UnlockVaultWithPassphrase("local-fallback-pass-3"));
        var detail = bridge.GetItem(created.Item.Id);
        Assert.NotNull(detail);
        Assert.Equal("Offline rotation body", detail.Item.ContentInline);
    }

    private sealed class LocalLoopbackLogoutTransport : IAuthHttpTransport, IDisposable
    {
        public Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)> SendAsync(
            HttpRequestMessage request,
            CancellationToken cancellationToken = default)
        {
            var path = request.RequestUri?.AbsolutePath;
            if (path == "/v1/auth/login/password")
            {
                var json = JsonSerializer.Serialize(new
                {
                    owner = new { username = "nervouna" },
                    token = "sess-logout-fallback",
                    token_id = "tok-logout",
                    token_type = "session",
                    scopes = new[] { "owner" },
                    expires_at = (long?)null
                });
                return Task.FromResult((
                    HttpStatusCode.OK,
                    json,
                    (IReadOnlyDictionary<string, string>)new Dictionary<string, string>()));
            }
            if (path == "/v1/auth/logout")
            {
                return Task.FromResult((
                    HttpStatusCode.OK,
                    "{\"ok\":true,\"revoked\":true}",
                    (IReadOnlyDictionary<string, string>)new Dictionary<string, string>()));
            }
            return Task.FromResult((
                HttpStatusCode.NotFound,
                "{\"error\":\"not found\"}",
                (IReadOnlyDictionary<string, string>)new Dictionary<string, string>()));
        }

        public void Dispose()
        {
        }
    }
}

using System.Text;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Xunit;

namespace Typica.Core.Tests.Security;

public sealed class PrivacyVaultTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly StorageLocations _locations;

    public PrivacyVaultTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-vault-{Guid.NewGuid():N}");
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
    public void Argon2idAndXChaCha20Poly1305MatchRfcVectorsAndRustSetupInterop()
    {
        var rfcKey = E2eeVaultCrypto.DeriveArgon2idRaw(
            password: Enumerable.Repeat((byte)0x01, 32).ToArray(),
            salt: Enumerable.Repeat((byte)0x02, 16).ToArray(),
            associatedData: Enumerable.Repeat((byte)0x04, 12).ToArray(),
            secret: Enumerable.Repeat((byte)0x03, 8).ToArray(),
            mCostKib: 32,
            tCost: 3,
            pCost: 4,
            outputLength: 32);
        var expectedHex = "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659";
        Assert.Equal(expectedHex, Convert.ToHexString(rfcKey).ToLowerInvariant());

        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        var setup = bridge.SetupVault("correct horse battery staple");

        var fromMnemonic = RecoveryKeyCodec.Parse(setup.RecoveryKeyMnemonic);
        var fromBase32 = RecoveryKeyCodec.Parse(setup.RecoveryKeyBase32);
        Assert.Equal(32, fromMnemonic.Length);
        Assert.Equal(fromMnemonic, fromBase32);
        Assert.Equal(setup.RecoveryKeyMnemonic, RecoveryKeyCodec.ToMnemonic(fromBase32));
        Assert.Equal(setup.RecoveryKeyBase32, RecoveryKeyCodec.ToBase32Grouped(fromMnemonic));

        var derivedVmk = E2eeVaultCrypto.DeriveVaultMasterKey("correct horse battery staple", setup.VaultKdfSalt);
        Assert.True(E2eeVaultCrypto.VerifyVaultKeyCheck(derivedVmk, setup.VaultKeyCheck));
        var wrongVmk = E2eeVaultCrypto.DeriveVaultMasterKey("wrong passphrase", setup.VaultKdfSalt);
        Assert.False(E2eeVaultCrypto.VerifyVaultKeyCheck(wrongVmk, setup.VaultKeyCheck));

        Assert.Throws<ArgumentException>(() => RecoveryKeyCodec.Parse("abandon ability"));
        Assert.Throws<ArgumentException>(() => RecoveryKeyCodec.Parse("INVALID!BASE32!"));
    }

    [Fact]
    public void VaultSearchIsUnlockedOnlyAndStrictlyExcludedFromCloudAiAndShares()
    {
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        var store = new WorkspaceStore(bridge);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("vault-isolation-pass-1");
        Assert.Equal(24, setup.RecoveryKeyMnemonic.Split(' ').Length);
        Assert.True(coordinator.IsVaultUnlocked);

        var vaultFolder = bridge.CreateFolder("Private Vault", isVault: true);
        var secretItem = bridge.CreateItem(new FfiItemCreate(
            Id: null,
            Kind: FfiItemKind.Markdown,
            Title: "ZeroLeak Blueprint",
            ContentInline: "SecretNuclearLaunchPhrase99 机密笔记",
            FolderId: vaultFolder.Id,
            TagNames: ["vault-only"],
            Pinned: false,
            Encrypt: false));

        Assert.Equal(FfiEncryptionMode.E2eeV1, secretItem.Item.EncryptionMode);
        Assert.Equal("ZeroLeak Blueprint", secretItem.Item.Title);

        var unlockedHits = bridge.Search("SecretNuclearLaunchPhrase99");
        Assert.Single(unlockedHits);
        Assert.True(unlockedHits[0].FromVault);

        var cjkHits = bridge.Search("机密笔记");
        Assert.Single(cjkHits);

        Assert.Throws<VaultIsolationException>(() =>
            VaultIsolationPolicy.EnsureCloudExportAllowed(secretItem.Item, vaultFolder));
        Assert.Throws<VaultIsolationException>(() =>
            VaultIsolationPolicy.EnsureAiIndexingAllowed(secretItem.Item, vaultFolder));
        Assert.Throws<VaultIsolationException>(() =>
            VaultIsolationPolicy.EnsurePublicShareAllowed(secretItem.Item, vaultFolder));

        coordinator.LockVault();
        Assert.False(coordinator.IsVaultUnlocked);
        Assert.Empty(bridge.Search("SecretNuclearLaunchPhrase99"));
        Assert.Empty(bridge.Search("机密笔记"));

        var lockedDetail = bridge.GetItem(secretItem.Item.Id);
        Assert.NotNull(lockedDetail);
        Assert.True(lockedDetail.Item.DecryptionLocked);
        Assert.Equal("[Encrypted]", lockedDetail.Item.Title);
        Assert.Null(lockedDetail.Item.ContentInline);
    }

    [Fact]
    public void VaultRecoveryRekeyHandlesConflictCopyAadAndRollsBackAtomicallyOnError()
    {
        var envelopeStore = new InMemoryVaultEnvelopeStore();
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        var store = new WorkspaceStore(bridge);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory),
            envelopeStore: envelopeStore);

        var setup = coordinator.SetupVault("initial-passphrase-99");
        var oldVmk = E2eeVaultCrypto.DeriveVaultMasterKey("initial-passphrase-99", setup.VaultKdfSalt);

        var bridgeItem = bridge.CreateItem(new FfiItemCreate(
            Id: null,
            Kind: FfiItemKind.Markdown,
            Title: "Vault Persistence Note",
            ContentInline: "Must survive passphrase rotation",
            FolderId: null,
            TagNames: [],
            Pinned: false,
            Encrypt: true));

        var origId = "01JVAULTORIG0000000000001";
        var conflictId = "01JVAULTCONFLICT000000002";
        var origEnc = E2eeVaultCrypto.EncryptInlineItem(oldVmk, "vk_1", origId, "Original Secret", "Original Body");
        envelopeStore.UpsertItem(new VaultEnvelopeItem(
            origId,
            FfiEncryptionMode.E2eeV1,
            origEnc.ContentInline,
            origEnc.EncryptionMeta,
            Revision: 1,
            DeletedAt: null));
        envelopeStore.AddRevision(new VaultEnvelopeRevision(
            Id: "rev-1",
            ItemId: origId,
            Revision: 1,
            ContentInline: origEnc.ContentInline,
            EncryptionMeta: origEnc.EncryptionMeta));

        var conflictSourceEnc = E2eeVaultCrypto.EncryptInlineItem(oldVmk, "vk_1", origId, "Conflict Secret Title", "Conflict Body Payload");
        var conflictMeta = conflictSourceEnc.EncryptionMeta with { SourceItemId = origId };
        envelopeStore.UpsertItem(new VaultEnvelopeItem(
            conflictId,
            FfiEncryptionMode.E2eeV1,
            conflictSourceEnc.ContentInline,
            conflictMeta,
            Revision: 1,
            DeletedAt: null));

        Assert.Throws<CryptographicVaultException>(() =>
            E2eeVaultCrypto.DecryptInlineItem(oldVmk, conflictId, conflictSourceEnc.ContentInline, conflictMeta));
        var decryptedConflict = E2eeVaultCrypto.DecryptConflictCopyInlineItem(
            oldVmk,
            conflictId,
            origId,
            conflictSourceEnc.ContentInline,
            conflictMeta);
        Assert.Equal("Conflict Secret Title", decryptedConflict.Title);
        Assert.Equal("Conflict Body Payload", decryptedConflict.ContentInline);

        var corruptId = "01JVAULTCORRUPT0000000099";
        envelopeStore.UpsertItem(new VaultEnvelopeItem(
            corruptId,
            FfiEncryptionMode.E2eeV1,
            "not-valid-cipher",
            new VaultEncryptionMeta("e2ee_v1", "vk_1", "v1.bad", "badnonce", "v1.badtitle", null),
            Revision: 1,
            DeletedAt: null));

        coordinator.LockVault();
        Assert.ThrowsAny<Exception>(() =>
            coordinator.RecoverAndRotateVaultPassphrase(setup.RecoveryKeyMnemonic, "rotated-passphrase-100"));
        Assert.False(coordinator.IsVaultUnlocked);

        Assert.True(coordinator.UnlockVaultWithPassphrase("initial-passphrase-99"));
        Assert.Equal("Must survive passphrase rotation", bridge.GetItem(bridgeItem.Item.Id)?.Item.ContentInline);
        Assert.Equal(origId, envelopeStore.GetItem(conflictId)?.EncryptionMeta.SourceItemId);

        envelopeStore.RemoveItem(corruptId);
        coordinator.LockVault();

        var rotated = coordinator.RecoverAndRotateVaultPassphrase(setup.RecoveryKeyBase32, "rotated-passphrase-100");
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.NotEqual(setup.RecoveryKeyBase32, rotated.RecoveryKeyBase32);

        var reloadedItem = bridge.GetItem(bridgeItem.Item.Id);
        Assert.Equal("Vault Persistence Note", reloadedItem?.Item.Title);
        Assert.Equal("Must survive passphrase rotation", reloadedItem?.Item.ContentInline);

        var newVmk = E2eeVaultCrypto.DeriveVaultMasterKey("rotated-passphrase-100", rotated.VaultKdfSalt);
        var rekeyedConflict = envelopeStore.GetItem(conflictId)!;
        Assert.Null(rekeyedConflict.EncryptionMeta.SourceItemId);
        var decryptedRekeyedConflict = E2eeVaultCrypto.DecryptInlineItem(
            newVmk,
            conflictId,
            rekeyedConflict.ContentInline,
            rekeyedConflict.EncryptionMeta);
        Assert.Equal("Conflict Secret Title", decryptedRekeyedConflict.Title);
        Assert.Equal("Conflict Body Payload", decryptedRekeyedConflict.ContentInline);

        var rekeyedRev = envelopeStore.GetRevisions(origId).Single();
        var decryptedRev = E2eeVaultCrypto.DecryptInlineItem(
            newVmk,
            origId,
            rekeyedRev.ContentInline,
            rekeyedRev.EncryptionMeta);
        Assert.Equal("Original Secret", decryptedRev.Title);

        coordinator.LockVault();
        Assert.False(coordinator.UnlockVaultWithPassphrase("initial-passphrase-99"));
        Assert.False(coordinator.UnlockVaultWithRecoveryKey(setup.RecoveryKeyMnemonic));
        Assert.True(coordinator.UnlockVaultWithPassphrase("rotated-passphrase-100"));

        coordinator.LockVault();
        Assert.True(coordinator.UnlockVaultWithRecoveryKey(rotated.RecoveryKeyMnemonic));
        Assert.True(coordinator.IsVaultUnlocked);
    }

    [Fact]
    public void DirtyEncryptedDraftIsSealedAndRedactedOnLockAndRestoredOnUnlock()
    {
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        var store = new WorkspaceStore(bridge);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            recoveryStateStore: new FileVaultRecoveryStore(_locations.ConfigDirectory));

        var setup = coordinator.SetupVault("draft-seal-pass-1");
        store.BootstrapColdStart();

        var created = store.CreateItem(
            title: "Vault Draft Title",
            content: "Original vault note content",
            kind: FfiItemKind.Markdown,
            encrypt: true);
        Assert.NotNull(created);

        bridge.PatchItem(created.Item.Id, new FfiItemPatch(
            Title: "Vault Draft Title Remote",
            ContentInline: "Concurrent remote change",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: created.Item.Revision));

        store.UpdateDraft("Unsaved Sensitive Draft Title", "Unsaved confidential draft text");
        Assert.True(store.HasUnsavedChanges);
        Assert.False(store.SaveDraft());
        Assert.NotNull(store.ActiveConflict);

        coordinator.LockVault();

        Assert.False(coordinator.IsVaultUnlocked);
        Assert.True(coordinator.HasSealedPendingDraft);
        Assert.Equal(string.Empty, store.DraftTitle);
        Assert.Equal(string.Empty, store.DraftContent);
        Assert.Null(store.SelectedItemDetail);
        Assert.Empty(store.Items);
        Assert.Empty(store.SearchHits);

        var rotated = coordinator.RecoverAndRotateVaultPassphrase(setup.RecoveryKeyMnemonic, "draft-seal-pass-2");
        Assert.True(coordinator.IsVaultUnlocked);
        Assert.False(coordinator.HasSealedPendingDraft);
        Assert.Equal("Unsaved Sensitive Draft Title", coordinator.DraftTitle);
        Assert.Equal("Unsaved confidential draft text", coordinator.DraftContent);
        Assert.True(coordinator.HasUnsavedChanges);
        Assert.NotNull(coordinator.ActiveConflict);
        Assert.Equal("Unsaved Sensitive Draft Title", store.DraftTitle);
        Assert.Equal("Unsaved confidential draft text", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);

        coordinator.LockVault();
        Assert.True(coordinator.UnlockVaultWithPassphrase("draft-seal-pass-2"));
        Assert.NotEmpty(rotated.RecoveryKeyBase32);
    }

    [Fact]
    public void PersistedRustVaultRotationRekeysSqliteItemsRevisionsAndInvalidatesOldCredentials()
    {
        string itemId;
        PrivacyVaultSetupOutcome initialSetup;
        PrivacyVaultSetupOutcome rotatedSetup;

        using (var bridge = TypicaWorkspaceBridge.Open(_locations))
        {
            var store = new WorkspaceStore(bridge);
            var coordinator = new WorkspaceSecurityCoordinator(bridge, workspaceStore: store);
            initialSetup = coordinator.SetupVault("persist-old-pass-1");

            var created = bridge.CreateItem(new FfiItemCreate(
                Id: null,
                Kind: FfiItemKind.Markdown,
                Title: "Persisted Vault Title v1",
                ContentInline: "Persisted Vault Body v1",
                FolderId: null,
                TagNames: ["vault"],
                Pinned: false,
                Encrypt: true));
            itemId = created.Item.Id;

            bridge.PatchItem(itemId, new FfiItemPatch(
                Title: "Persisted Vault Title v2",
                ContentInline: "Persisted Vault Body v2",
                ClearContent: false,
                FolderId: null,
                ClearFolder: false,
                Pinned: null,
                Archived: null,
                TagNames: null,
                BaseRevision: created.Item.Revision));

            coordinator.LockVault();
            Assert.False(bridge.IsVaultUnlocked());

            rotatedSetup = coordinator.RecoverAndRotateVaultPassphrase(
                initialSetup.RecoveryKeyMnemonic,
                "persist-new-pass-2");
            Assert.True(coordinator.IsVaultUnlocked);
            Assert.True(bridge.IsVaultUnlocked());
        }

        using var reopenedBridge = TypicaWorkspaceBridge.Open(_locations);
        var reopenedStore = new WorkspaceStore(reopenedBridge);
        var reopenedCoordinator = new WorkspaceSecurityCoordinator(
            reopenedBridge,
            workspaceStore: reopenedStore);

        Assert.False(reopenedBridge.UnlockVault("persist-old-pass-1"));
        Assert.False(reopenedBridge.UnlockVaultWithRecoveryKey(initialSetup.RecoveryKeyMnemonic));
        Assert.False(reopenedCoordinator.UnlockVaultWithPassphrase("persist-old-pass-1"));
        Assert.False(reopenedCoordinator.UnlockVaultWithRecoveryKey(initialSetup.RecoveryKeyBase32));

        Assert.True(reopenedCoordinator.UnlockVaultWithPassphrase("persist-new-pass-2"));
        Assert.True(reopenedCoordinator.IsVaultUnlocked);

        var detail = reopenedBridge.GetItem(itemId);
        Assert.NotNull(detail);
        Assert.Equal("Persisted Vault Title v2", detail.Item.Title);
        Assert.Equal("Persisted Vault Body v2", detail.Item.ContentInline);

        var restored = reopenedBridge.RestoreItemRevision(itemId, 1);
        Assert.Equal("Persisted Vault Title v1", restored.Item.Title);
        Assert.Equal("Persisted Vault Body v1", restored.Item.ContentInline);

        reopenedCoordinator.LockVault();
        Assert.False(reopenedCoordinator.IsVaultUnlocked);
        Assert.True(reopenedCoordinator.UnlockVaultWithRecoveryKey(rotatedSetup.RecoveryKeyBase32));
        Assert.True(reopenedCoordinator.IsVaultUnlocked);
    }

    [Fact]
    public void ExistingOrImportedVaultWithoutRecoveryJsonUnsealsSealedDraftAcrossLockAndPassphraseUnlock()
    {
        FfiVaultSetupResult setup;
        using (var bridge = TypicaWorkspaceBridge.Open(_locations))
        {
            setup = bridge.SetupVault("existing-vault-pass-1");
            var store = new WorkspaceStore(bridge);
            var emptyRecoveryStore = new InMemoryVaultRecoveryStore();
            var coordinator = new WorkspaceSecurityCoordinator(
                bridge,
                workspaceStore: store,
                recoveryStateStore: emptyRecoveryStore);

            Assert.Null(emptyRecoveryStore.Load());
            Assert.True(coordinator.UnlockVaultWithPassphrase("existing-vault-pass-1"));
            store.BootstrapColdStart();

            var created = store.CreateItem(
                title: "Existing Vault Item",
                content: "Initial body",
                kind: FfiItemKind.Markdown,
                encrypt: true);
            Assert.NotNull(created);

            store.UpdateDraft("Unsaved Without Recovery Json", "Confidential body without recovery json");
            Assert.True(store.HasUnsavedChanges);

            coordinator.LockVault();
            Assert.False(coordinator.IsVaultUnlocked);
            Assert.True(coordinator.HasSealedPendingDraft);
            Assert.Equal(string.Empty, store.DraftTitle);
            Assert.Equal(string.Empty, store.DraftContent);

            Assert.True(coordinator.UnlockVaultWithPassphrase("existing-vault-pass-1"));
            Assert.True(coordinator.IsVaultUnlocked);
            Assert.False(coordinator.HasSealedPendingDraft);
            Assert.Equal("Unsaved Without Recovery Json", store.DraftTitle);
            Assert.Equal("Confidential body without recovery json", store.DraftContent);
            Assert.True(store.HasUnsavedChanges);

            coordinator.LockVault();
            Assert.True(coordinator.UnlockVaultWithRecoveryKey(setup.RecoveryKeyMnemonic));
            coordinator.PrivacyVault.SealPendingDraft(new SealedPendingDraft(
                created.Item.Id,
                "Recovery Draft Title",
                "Recovery Draft Body",
                true,
                null));
            coordinator.LockVault();

            Assert.True(coordinator.UnlockVaultWithRecoveryKey(setup.RecoveryKeyBase32));
            var unsealedRecoveryDraft = coordinator.PrivacyVault.ConsumeUnsealedPendingDraft();
            Assert.NotNull(unsealedRecoveryDraft);
            Assert.Equal("Recovery Draft Title", unsealedRecoveryDraft.Title);
            Assert.Equal("Recovery Draft Body", unsealedRecoveryDraft.Content);
        }

        var importedRoot = Path.Combine(_tempRoot, "imported-vault");
        var importedLocations = TypicaWorkspaceBridge.DefaultStorageLocations(importedRoot);
        using var importedBridge = TypicaWorkspaceBridge.Open(importedLocations);
        importedBridge.ImportVaultParams(setup.VaultKdfSalt, setup.VaultKeyCheck);

        var importedRecoveryStore = new FileVaultRecoveryStore(importedLocations.ConfigDirectory);
        Assert.Null(importedRecoveryStore.Load());

        var importedCoordinator = new WorkspaceSecurityCoordinator(
            importedBridge,
            recoveryStateStore: importedRecoveryStore);

        Assert.True(importedCoordinator.UnlockVaultWithPassphrase("existing-vault-pass-1"));
        importedCoordinator.PrivacyVault.SealPendingDraft(new SealedPendingDraft(
            "imported-item-1",
            "Imported Draft Title",
            "Imported Draft Content",
            true,
            null));
        importedCoordinator.LockVault();
        Assert.False(importedCoordinator.IsVaultUnlocked);
        Assert.True(importedCoordinator.HasSealedPendingDraft);

        Assert.True(importedCoordinator.UnlockVaultWithPassphrase("existing-vault-pass-1"));
        var unsealedImportedDraft = importedCoordinator.PrivacyVault.ConsumeUnsealedPendingDraft();
        Assert.NotNull(unsealedImportedDraft);
        Assert.Equal("Imported Draft Title", unsealedImportedDraft.Title);
        Assert.Equal("Imported Draft Content", unsealedImportedDraft.Content);
    }
}

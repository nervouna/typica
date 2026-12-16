using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Xunit;

namespace Typica.Core.Tests.Security;

public sealed class PinLockoutAndStartupGateTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly StorageLocations _locations;

    public PinLockoutAndStartupGateTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-pin-{Guid.NewGuid():N}");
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
    public void PersistedPinRateLimitingAndCooldownSurviveWorkspaceReopen()
    {
        var clockNow = new DateTimeOffset(2026, 1, 1, 12, 0, 0, TimeSpan.Zero);
        DateTimeOffset NowProvider() => clockNow;

        using (var bridge = TypicaWorkspaceBridge.Open(_locations))
        {
            var coordinator = new WorkspaceSecurityCoordinator(
                bridge,
                pinRateLimitStore: new FilePinRateLimitStore(_locations.ConfigDirectory),
                utcNow: NowProvider);

            coordinator.SetLocalPin("4242", "4242");
            coordinator.LockWorkspace(LockReason.UserInitiated);
            Assert.True(coordinator.IsAppLocked);

            for (var attempt = 1; attempt < PinRateLimitPolicy.MaxUnthrottledAttempts; attempt++)
            {
                Assert.False(coordinator.VerifyPinAndUnlock("0000"));
                Assert.Equal(attempt, coordinator.PinFailedAttempts);
                Assert.Equal(0, coordinator.PinLockoutRemainingSeconds);
            }

            Assert.False(coordinator.VerifyPinAndUnlock("0000"));
            Assert.Equal(PinRateLimitPolicy.MaxUnthrottledAttempts, coordinator.PinFailedAttempts);
            Assert.Equal(5, coordinator.PinLockoutRemainingSeconds);
        }

        using (var reopenedBridge = TypicaWorkspaceBridge.Open(_locations))
        {
            var reopenedCoordinator = new WorkspaceSecurityCoordinator(
                reopenedBridge,
                pinRateLimitStore: new FilePinRateLimitStore(_locations.ConfigDirectory),
                utcNow: NowProvider);

            reopenedCoordinator.BootstrapColdStartGated();
            Assert.True(reopenedCoordinator.PinConfigured);
            Assert.True(reopenedCoordinator.IsAppLocked);
            Assert.Equal(PinRateLimitPolicy.MaxUnthrottledAttempts, reopenedCoordinator.PinFailedAttempts);
            Assert.Equal(5, reopenedCoordinator.PinLockoutRemainingSeconds);

            var lockoutEx = Assert.Throws<PinLockoutException>(() =>
                reopenedCoordinator.VerifyPinAndUnlock("4242"));
            Assert.Equal(5, lockoutEx.RemainingSeconds);
            Assert.True(reopenedCoordinator.IsAppLocked);

            clockNow = clockNow.AddSeconds(6);
            Assert.Equal(0, reopenedCoordinator.PinLockoutRemainingSeconds);
            Assert.False(reopenedCoordinator.VerifyPinAndUnlock("9999"));
            Assert.Equal(6, reopenedCoordinator.PinFailedAttempts);
            Assert.Equal(15, reopenedCoordinator.PinLockoutRemainingSeconds);

            clockNow = clockNow.AddSeconds(16);
            Assert.True(reopenedCoordinator.VerifyPinAndUnlock("4242"));
            Assert.False(reopenedCoordinator.IsAppLocked);
            Assert.Equal(0, reopenedCoordinator.PinFailedAttempts);
            Assert.Equal(0, reopenedCoordinator.PinLockoutRemainingSeconds);
        }
    }

    [Fact]
    public void ColdStartGatesItemHydrationBehindPinOrWindowsHelloWhenPinConfigured()
    {
        string createdId;
        using (var seeder = TypicaWorkspaceBridge.Open(_locations))
        {
            var folder = seeder.CreateFolder("Private Notes");
            seeder.CreateTag("secret");
            var created = seeder.CreateItem(new FfiItemCreate(
                Id: null,
                Kind: FfiItemKind.Markdown,
                Title: "Sensitive Board Memo",
                ContentInline: "Confidential M&A metrics",
                FolderId: folder.Id,
                TagNames: ["secret"],
                Pinned: true,
                Encrypt: false));
            createdId = created.Item.Id;
            seeder.SetLastOpenItemId(createdId);
            seeder.SetConfig("theme.active", "\"dark\"");
            seeder.SetLocalPin("258046");
        }

        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        var store = new WorkspaceStore(bridge);
        var shield = new RecordingPrivacyShield();
        var hello = new StubWindowsHelloProvider(
            WindowsHelloAvailability.Available,
            WindowsHelloVerificationStatus.Canceled,
            WindowsHelloVerificationStatus.Verified);
        var secretStore = new InMemorySecretStore();
        secretStore.SaveString(SecretAccountKeys.BearerToken, "cached-bearer-token");
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            secretStore: secretStore,
            windowsHelloProvider: hello,
            pinRateLimitStore: new FilePinRateLimitStore(_locations.ConfigDirectory),
            privacyShield: shield);

        coordinator.BootstrapColdStartGated();

        Assert.True(coordinator.PinConfigured);
        Assert.True(coordinator.IsAppLocked);
        Assert.True(coordinator.StartupGate.HasPendingSnapshot);
        Assert.Equal("dark", coordinator.ActiveTheme.Id);
        Assert.Empty(coordinator.HydratedItems);
        Assert.Empty(coordinator.HydratedFolders);
        Assert.Empty(coordinator.HydratedTags);
        Assert.Null(coordinator.SelectedItemDetail);
        Assert.Empty(store.Items);
        Assert.Null(store.SelectedItemDetail);
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.True(shield.IsCloaked);
        Assert.True(shield.IsBlurred);
        Assert.False(coordinator.IsSignedIn);

        Assert.False(coordinator.VerifyPinAndUnlock("000000"));
        Assert.True(coordinator.IsAppLocked);
        Assert.Empty(coordinator.HydratedItems);
        Assert.Empty(store.Items);

        var canceledHello = coordinator.UnlockWithWindowsHelloAsync().GetAwaiter().GetResult();
        Assert.False(canceledHello);
        Assert.True(coordinator.IsAppLocked);
        Assert.Empty(coordinator.HydratedItems);

        var verifiedHello = coordinator.UnlockWithWindowsHelloAsync().GetAwaiter().GetResult();
        Assert.True(verifiedHello);
        Assert.False(coordinator.IsAppLocked);
        Assert.False(coordinator.StartupGate.HasPendingSnapshot);
        Assert.Single(coordinator.HydratedItems);
        Assert.Equal("Sensitive Board Memo", coordinator.HydratedItems[0].Title);
        Assert.Equal(createdId, coordinator.SelectedItemDetail?.Item.Id);
        Assert.Single(store.Items);
        Assert.Equal(createdId, store.SelectedItemDetail?.Item.Id);
        Assert.False(store.IsVaultLockedScreenActive);
        Assert.False(shield.IsCloaked);
        Assert.False(shield.IsBlurred);
    }

    [Fact]
    public async Task DpapiSecretStoreAndBiometricVaultProtectorEnforceProtectionBoundaries()
    {
        var hello = new StubWindowsHelloProvider(
            WindowsHelloAvailability.Available,
            WindowsHelloVerificationStatus.Verified,
            WindowsHelloVerificationStatus.Canceled,
            WindowsHelloVerificationStatus.Verified);
        var memoryStore = new InMemorySecretStore();
        var protector = new VaultBiometricProtector(memoryStore, hello);

        await protector.SaveProtectedVaultPassphraseAsync("vault-pass-987");
        Assert.True(memoryStore.RequiresUserPresence(SecretAccountKeys.VaultPassphrase));

        var denied = await protector.UnlockAndReadVaultPassphraseAsync();
        Assert.Null(denied);

        var granted = await protector.UnlockAndReadVaultPassphraseAsync();
        Assert.Equal("vault-pass-987", granted);

        var dpapiDir = Path.Combine(_tempRoot, "dpapi-secrets");
        var dpapiStore = new DpapiSecretStore(dpapiDir, scopeKey: "test-workspace");
        if (OperatingSystem.IsWindows())
        {
            dpapiStore.SaveString(SecretAccountKeys.BearerToken, "super-secret-bearer-token", requireUserPresence: true);
            var files = Directory.GetFiles(dpapiDir);
            Assert.Single(files);
            var rawCipher = File.ReadAllBytes(files[0]);
            Assert.DoesNotContain("super-secret-bearer-token", System.Text.Encoding.UTF8.GetString(rawCipher));

            var roundTripped = dpapiStore.ReadString(SecretAccountKeys.BearerToken);
            Assert.Equal("super-secret-bearer-token", roundTripped);

            Assert.True(dpapiStore.DeleteSecret(SecretAccountKeys.BearerToken));
            Assert.Null(dpapiStore.ReadString(SecretAccountKeys.BearerToken));
        }
        else
        {
            Assert.Throws<PlatformNotSupportedException>(() =>
                dpapiStore.SaveString(SecretAccountKeys.BearerToken, "super-secret-bearer-token"));
        }
    }

    [Fact]
    public void IdleLockTimeoutTriggersLockAndPrivacyShield()
    {
        var clockNow = new DateTimeOffset(2026, 2, 1, 9, 0, 0, TimeSpan.Zero);
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        var store = new WorkspaceStore(bridge);
        var shield = new RecordingPrivacyShield();
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            privacyShield: shield,
            utcNow: () => clockNow);

        coordinator.SetLocalPin("1357");
        coordinator.BootstrapColdStartGated();
        coordinator.ConfigureIdleLockTimeout(TimeSpan.FromMinutes(5));

        clockNow = clockNow.AddMinutes(4);
        Assert.False(coordinator.EvaluateIdleTimeout());
        Assert.False(coordinator.IsAppLocked);

        coordinator.RecordUserActivity();
        clockNow = clockNow.AddMinutes(4);
        Assert.False(coordinator.EvaluateIdleTimeout());
        Assert.False(coordinator.IsAppLocked);

        clockNow = clockNow.AddMinutes(2);
        Assert.True(coordinator.EvaluateIdleTimeout());
        Assert.True(coordinator.IsAppLocked);
        Assert.True(shield.IsCloaked);
        Assert.True(shield.IsBlurred);
    }

    [Fact]
    public async Task OrdinaryDirtyAndConflictingDraftsArePreservedAcrossManualAndIdleLock()
    {
        var clockNow = new DateTimeOffset(2026, 3, 1, 10, 0, 0, TimeSpan.Zero);
        using var bridge = TypicaWorkspaceBridge.Open(_locations);
        var store = new WorkspaceStore(bridge);
        var hello = new StubWindowsHelloProvider(
            WindowsHelloAvailability.Available,
            WindowsHelloVerificationStatus.Verified);
        var coordinator = new WorkspaceSecurityCoordinator(
            bridge,
            workspaceStore: store,
            windowsHelloProvider: hello,
            pinRateLimitStore: new FilePinRateLimitStore(_locations.ConfigDirectory),
            utcNow: () => clockNow);

        coordinator.SetLocalPin("2468");
        store.BootstrapColdStart();

        var created = store.CreateItem(
            title: "Ordinary Title",
            content: "Initial ordinary body",
            kind: FfiItemKind.Markdown,
            encrypt: false);
        Assert.NotNull(created);

        store.UpdateDraft("Edited Ordinary Title", "Unsaved ordinary body");
        Assert.True(store.HasUnsavedChanges);

        coordinator.LockWorkspace(LockReason.UserInitiated);
        Assert.True(coordinator.IsAppLocked);
        Assert.True(store.IsVaultLockedScreenActive);
        Assert.Equal(string.Empty, store.DraftTitle);
        Assert.Equal(string.Empty, store.DraftContent);
        Assert.Equal(string.Empty, coordinator.DraftTitle);
        Assert.Equal(string.Empty, coordinator.DraftContent);
        Assert.False(store.HasUnsavedChanges);

        Assert.True(coordinator.VerifyPinAndUnlock("2468"));
        Assert.False(coordinator.IsAppLocked);
        Assert.False(store.IsVaultLockedScreenActive);
        Assert.Equal(created.Item.Id, store.SelectedItemDetail?.Item.Id);
        Assert.Equal("Edited Ordinary Title", store.DraftTitle);
        Assert.Equal("Unsaved ordinary body", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);
        Assert.Equal("Edited Ordinary Title", coordinator.DraftTitle);
        Assert.Equal("Unsaved ordinary body", coordinator.DraftContent);
        Assert.True(coordinator.HasUnsavedChanges);

        bridge.PatchItem(created.Item.Id, new FfiItemPatch(
            Title: "Remote Ordinary Title",
            ContentInline: "Remote ordinary payload",
            ClearContent: false,
            FolderId: null,
            ClearFolder: false,
            Pinned: null,
            Archived: null,
            TagNames: null,
            BaseRevision: created.Item.Revision));

        store.UpdateDraft("Conflicting Ordinary Title", "Conflicting ordinary body");
        Assert.False(store.SaveDraft());
        Assert.NotNull(store.ActiveConflict);

        coordinator.ConfigureIdleLockTimeout(TimeSpan.FromMinutes(2));
        clockNow = clockNow.AddMinutes(3);
        Assert.True(coordinator.EvaluateIdleTimeout());
        Assert.True(coordinator.IsAppLocked);
        Assert.Equal(string.Empty, store.DraftTitle);
        Assert.Null(store.ActiveConflict);

        Assert.True(await coordinator.UnlockWithWindowsHelloAsync());
        Assert.False(coordinator.IsAppLocked);
        Assert.Equal("Conflicting Ordinary Title", store.DraftTitle);
        Assert.Equal("Conflicting ordinary body", store.DraftContent);
        Assert.True(store.HasUnsavedChanges);
        Assert.NotNull(store.ActiveConflict);
        Assert.NotNull(coordinator.ActiveConflict);

        Assert.True(store.ResolveConflictKeepLocalDraft());
        Assert.Null(store.ActiveConflict);
        Assert.Equal("Conflicting ordinary body", bridge.GetItem(created.Item.Id)?.Item.ContentInline);
    }

    private sealed class RecordingPrivacyShield : IWindowPrivacyShield
    {
        public bool IsCloaked { get; private set; }
        public bool IsBlurred { get; private set; }
        public bool IsScreenCaptureExcluded { get; private set; }

        public void ApplyLockedShield()
        {
            IsCloaked = true;
            IsBlurred = true;
            IsScreenCaptureExcluded = true;
        }

        public void ClearLockedShield()
        {
            IsCloaked = false;
            IsBlurred = false;
        }

        public void SetScreenCaptureExcluded(bool excluded)
        {
            IsScreenCaptureExcluded = excluded;
        }
    }
}

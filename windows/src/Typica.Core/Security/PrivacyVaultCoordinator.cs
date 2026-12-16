using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using Typica.Core.Ffi;

namespace Typica.Core.Security;

public sealed record VaultEnvelopeItem(
    string Id,
    FfiEncryptionMode EncryptionMode,
    string? ContentInline,
    VaultEncryptionMeta EncryptionMeta,
    ulong Revision,
    long? DeletedAt);

public sealed record VaultEnvelopeRevision(
    string Id,
    string ItemId,
    ulong Revision,
    string? ContentInline,
    VaultEncryptionMeta EncryptionMeta);

public interface IVaultEnvelopeStore
{
    IReadOnlyList<VaultEnvelopeItem> ListEncryptedItems();
    VaultEnvelopeItem? GetItem(string itemId);
    void UpsertItem(VaultEnvelopeItem item);
    bool RemoveItem(string itemId);
    IReadOnlyList<VaultEnvelopeRevision> GetRevisions(string itemId);
    void AddRevision(VaultEnvelopeRevision revision);
    void ReplaceAllTransactional(IReadOnlyList<VaultEnvelopeItem> items, IReadOnlyList<VaultEnvelopeRevision> revisions);
}

public sealed class InMemoryVaultEnvelopeStore : IVaultEnvelopeStore
{
    private readonly object _gate = new();
    private readonly Dictionary<string, VaultEnvelopeItem> _items = new(StringComparer.Ordinal);
    private readonly List<VaultEnvelopeRevision> _revisions = [];

    public IReadOnlyList<VaultEnvelopeItem> ListEncryptedItems()
    {
        lock (_gate)
        {
            return _items.Values.Where(i => i.EncryptionMode == FfiEncryptionMode.E2eeV1).ToList();
        }
    }

    public VaultEnvelopeItem? GetItem(string itemId)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(itemId);
        lock (_gate)
        {
            return _items.GetValueOrDefault(itemId);
        }
    }

    public void UpsertItem(VaultEnvelopeItem item)
    {
        ArgumentNullException.ThrowIfNull(item);
        lock (_gate)
        {
            _items[item.Id] = item;
        }
    }

    public bool RemoveItem(string itemId)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(itemId);
        lock (_gate)
        {
            var removed = _items.Remove(itemId);
            _revisions.RemoveAll(r => r.ItemId == itemId);
            return removed;
        }
    }

    public IReadOnlyList<VaultEnvelopeRevision> GetRevisions(string itemId)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(itemId);
        lock (_gate)
        {
            return _revisions.Where(r => r.ItemId == itemId).ToList();
        }
    }

    public void AddRevision(VaultEnvelopeRevision revision)
    {
        ArgumentNullException.ThrowIfNull(revision);
        lock (_gate)
        {
            _revisions.Add(revision);
        }
    }

    public void ReplaceAllTransactional(
        IReadOnlyList<VaultEnvelopeItem> items,
        IReadOnlyList<VaultEnvelopeRevision> revisions)
    {
        ArgumentNullException.ThrowIfNull(items);
        ArgumentNullException.ThrowIfNull(revisions);
        lock (_gate)
        {
            foreach (var item in items)
            {
                _items[item.Id] = item;
            }

            var updatedItemIds = new HashSet<string>(items.Select(i => i.Id), StringComparer.Ordinal);
            foreach (var rev in revisions)
            {
                updatedItemIds.Add(rev.ItemId);
            }

            _revisions.RemoveAll(r => updatedItemIds.Contains(r.ItemId));
            _revisions.AddRange(revisions);
        }
    }
}

public sealed record PersistedVaultRecoveryState(
    [property: JsonPropertyName("version")] string Version,
    [property: JsonPropertyName("active_key_id")] string ActiveKeyId,
    [property: JsonPropertyName("vault_kdf_salt")] string VaultKdfSalt,
    [property: JsonPropertyName("vault_key_check")] string VaultKeyCheck,
    [property: JsonPropertyName("wrapped_vmk_by_recovery")] string WrappedVmkByRecovery,
    [property: JsonPropertyName("wrapped_bridge_secret_by_vmk")] string WrappedBridgeSecretByVmk);

public interface IVaultRecoveryStateStore
{
    PersistedVaultRecoveryState? Load();
    void Save(PersistedVaultRecoveryState state);
    void Clear();
}

public sealed class InMemoryVaultRecoveryStore : IVaultRecoveryStateStore
{
    private readonly object _gate = new();
    private PersistedVaultRecoveryState? _state;

    public PersistedVaultRecoveryState? Load()
    {
        lock (_gate)
        {
            return _state;
        }
    }

    public void Save(PersistedVaultRecoveryState state)
    {
        ArgumentNullException.ThrowIfNull(state);
        lock (_gate)
        {
            _state = state;
        }
    }

    public void Clear()
    {
        lock (_gate)
        {
            _state = null;
        }
    }
}

public sealed class FileVaultRecoveryStore : IVaultRecoveryStateStore
{
    private readonly string _filePath;
    private readonly object _ioGate = new();

    public FileVaultRecoveryStore(string configDirectory)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(configDirectory);
        _filePath = Path.Combine(Path.GetFullPath(configDirectory), "vault-recovery.json");
    }

    public PersistedVaultRecoveryState? Load()
    {
        lock (_ioGate)
        {
            if (!File.Exists(_filePath))
            {
                return null;
            }
            var json = File.ReadAllText(_filePath);
            return JsonSerializer.Deserialize<PersistedVaultRecoveryState>(json);
        }
    }

    public void Save(PersistedVaultRecoveryState state)
    {
        ArgumentNullException.ThrowIfNull(state);
        lock (_ioGate)
        {
            var dir = Path.GetDirectoryName(_filePath)!;
            Directory.CreateDirectory(dir);
            var temp = $"{_filePath}.{Guid.NewGuid():N}.tmp";
            File.WriteAllText(temp, JsonSerializer.Serialize(state));
            File.Move(temp, _filePath, overwrite: true);
        }
    }

    public void Clear()
    {
        lock (_ioGate)
        {
            if (File.Exists(_filePath))
            {
                File.Delete(_filePath);
            }
        }
    }
}

public sealed class VaultIsolationException : InvalidOperationException
{
    public VaultIsolationException(string message)
        : base(message)
    {
    }
}

public static class VaultIsolationPolicy
{
    public static bool IsVaultProtected(FfiItem item, FfiFolder? folder = null)
    {
        ArgumentNullException.ThrowIfNull(item);
        return item.EncryptionMode == FfiEncryptionMode.E2eeV1 || folder?.IsVault == true;
    }

    public static void EnsureCloudExportAllowed(FfiItem item, FfiFolder? folder = null)
    {
        if (IsVaultProtected(item, folder))
        {
            throw new VaultIsolationException("Privacy Vault items must remain locally encrypted and cannot be exported in plaintext to cloud integrations.");
        }
    }

    public static void EnsureAiIndexingAllowed(FfiItem item, FfiFolder? folder = null)
    {
        if (IsVaultProtected(item, folder))
        {
            throw new VaultIsolationException("Privacy Vault items are excluded from AI assistant context, embeddings, and MCP scopes.");
        }
    }

    public static void EnsurePublicShareAllowed(FfiItem item, FfiFolder? folder = null)
    {
        if (IsVaultProtected(item, folder))
        {
            throw new VaultIsolationException("Privacy Vault items cannot be published via unauthenticated share links.");
        }
    }
}

public sealed record SealedPendingDraft(
    string? ItemId,
    string Title,
    string Content,
    bool HasUnsavedChanges,
    ConflictNotice? ActiveConflict);

public sealed record PrivacyVaultSetupOutcome(
    string VaultKdfSalt,
    string VaultKeyCheck,
    string RecoveryKeyMnemonic,
    string RecoveryKeyBase32,
    string KeyId);

public sealed class PrivacyVaultCoordinator : IDisposable
{
    private static readonly byte[] BridgeSecretAad = Encoding.ASCII.GetBytes("typica:bridge-secret:v1");
    private static readonly byte[] SealedDraftAad = Encoding.ASCII.GetBytes("typica:sealed-draft:v1");

    private readonly TypicaWorkspaceBridge _bridge;
    private readonly IVaultRecoveryStateStore _recoveryStore;
    private readonly IVaultEnvelopeStore _envelopeStore;
    private byte[]? _activeVmk;
    private string? _sealedDraftToken;
    private PersistedVaultRecoveryState? _cachedState;

    public PrivacyVaultCoordinator(
        TypicaWorkspaceBridge bridge,
        IVaultRecoveryStateStore? recoveryStore = null,
        IVaultEnvelopeStore? envelopeStore = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _recoveryStore = recoveryStore ?? new InMemoryVaultRecoveryStore();
        _envelopeStore = envelopeStore ?? new InMemoryVaultEnvelopeStore();
        _cachedState = _recoveryStore.Load();
    }

    public bool IsVaultUnlocked => _bridge.IsVaultUnlocked() && _activeVmk is not null;
    public bool HasSealedPendingDraft => !string.IsNullOrEmpty(_sealedDraftToken);
    public string ActiveKeyId => (_cachedState ?? _recoveryStore.Load())?.ActiveKeyId ?? "vk_1";
    public IVaultEnvelopeStore EnvelopeStore => _envelopeStore;

    public PrivacyVaultSetupOutcome SetupVault(string passphrase)
    {
        if (string.IsNullOrEmpty(passphrase))
        {
            throw new ArgumentException("Vault passphrase must not be empty.", nameof(passphrase));
        }

        var bridgeSetup = _bridge.SetupVault(passphrase);
        var recoveryBytes = RecoveryKeyCodec.Parse(bridgeSetup.RecoveryKeyBase32);
        var vmk = E2eeVaultCrypto.DeriveVaultMasterKey(passphrase, bridgeSetup.VaultKdfSalt);

        try
        {
            var wrappedVmkByRecovery = E2eeVaultCrypto.WrapVmkWithRecoveryKey(recoveryBytes, vmk);
            var bridgeSecretBytes = Encoding.UTF8.GetBytes(passphrase);
            try
            {
                var wrappedBridgeSecret = E2eeVaultCrypto.SealVersionedToken(vmk, bridgeSecretBytes, BridgeSecretAad);
                var state = new PersistedVaultRecoveryState(
                    Version: "e2ee_v1",
                    ActiveKeyId: "vk_1",
                    VaultKdfSalt: bridgeSetup.VaultKdfSalt,
                    VaultKeyCheck: bridgeSetup.VaultKeyCheck,
                    WrappedVmkByRecovery: wrappedVmkByRecovery,
                    WrappedBridgeSecretByVmk: wrappedBridgeSecret);
                _recoveryStore.Save(state);
                _cachedState = state;
            }
            finally
            {
                CryptographicOperations.ZeroMemory(bridgeSecretBytes);
            }

            SetActiveVmk(vmk);
            return new PrivacyVaultSetupOutcome(
                bridgeSetup.VaultKdfSalt,
                bridgeSetup.VaultKeyCheck,
                bridgeSetup.RecoveryKeyMnemonic,
                bridgeSetup.RecoveryKeyBase32,
                "vk_1");
        }
        catch
        {
            ZeroAndClear(ref vmk);
            throw;
        }
        finally
        {
            CryptographicOperations.ZeroMemory(recoveryBytes);
        }
    }

    public bool UnlockVaultWithPassphrase(string passphrase)
    {
        if (string.IsNullOrEmpty(passphrase))
        {
            return false;
        }

        if (!_bridge.UnlockVault(passphrase))
        {
            return false;
        }

        var state = _recoveryStore.Load() ?? _cachedState;
        if (state is null)
        {
            SetActiveVmk(DeriveFallbackDraftKeyFromPassphrase(passphrase));
            return true;
        }

        byte[]? candidateVmk = null;
        try
        {
            candidateVmk = E2eeVaultCrypto.DeriveVaultMasterKey(passphrase, state.VaultKdfSalt);
            if (E2eeVaultCrypto.VerifyVaultKeyCheck(candidateVmk, state.VaultKeyCheck))
            {
                _cachedState = state;
                SetActiveVmk(candidateVmk);
                candidateVmk = null;
                return true;
            }
        }
        catch (CryptographicVaultException)
        {
        }
        finally
        {
            ZeroAndClear(ref candidateVmk);
        }

        SetActiveVmk(DeriveFallbackDraftKeyFromPassphrase(passphrase));
        return true;
    }

    public bool UnlockVaultWithRecoveryKey(string recoveryKeyInput)
    {
        if (string.IsNullOrWhiteSpace(recoveryKeyInput))
        {
            return false;
        }

        bool unlocked;
        try
        {
            unlocked = _bridge.UnlockVaultWithRecoveryKey(recoveryKeyInput);
        }
        catch (Exception ex) when (ex is FfiException or ArgumentException or CryptographicVaultException)
        {
            return false;
        }

        if (!unlocked)
        {
            return false;
        }

        byte[]? recoveryBytes = null;
        byte[]? vmk = null;
        try
        {
            recoveryBytes = RecoveryKeyCodec.Parse(recoveryKeyInput);
            var state = _recoveryStore.Load() ?? _cachedState;
            if (state is not null)
            {
                try
                {
                    vmk = E2eeVaultCrypto.UnwrapVmkWithRecoveryKey(recoveryBytes, state.WrappedVmkByRecovery);
                    if (E2eeVaultCrypto.VerifyVaultKeyCheck(vmk, state.VaultKeyCheck))
                    {
                        _cachedState = state;
                        SetActiveVmk(vmk);
                        vmk = null;
                        return true;
                    }
                }
                catch (Exception ex) when (ex is ArgumentException or CryptographicVaultException)
                {
                }
            }

            SetActiveVmk(DeriveFallbackDraftKeyFromRecoveryKey(recoveryBytes));
            return true;
        }
        catch (Exception ex) when (ex is ArgumentException or CryptographicVaultException)
        {
            return false;
        }
        finally
        {
            ZeroAndClear(ref recoveryBytes);
            ZeroAndClear(ref vmk);
        }
    }

    public void SealPendingDraft(SealedPendingDraft draft)
    {
        ArgumentNullException.ThrowIfNull(draft);
        if (_activeVmk is null)
        {
            throw new CryptographicVaultException("Cannot seal pending vault draft while vault master key is unavailable.");
        }

        var jsonBytes = JsonSerializer.SerializeToUtf8Bytes(draft);
        try
        {
            _sealedDraftToken = E2eeVaultCrypto.SealVersionedToken(_activeVmk, jsonBytes, SealedDraftAad);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(jsonBytes);
        }
    }

    public SealedPendingDraft? ConsumeUnsealedPendingDraft()
    {
        if (string.IsNullOrEmpty(_sealedDraftToken) || _activeVmk is null)
        {
            return null;
        }

        var token = _sealedDraftToken;
        var plainBytes = E2eeVaultCrypto.OpenVersionedToken(_activeVmk, token, SealedDraftAad);
        try
        {
            var draft = JsonSerializer.Deserialize<SealedPendingDraft>(plainBytes);
            _sealedDraftToken = null;
            return draft;
        }
        finally
        {
            CryptographicOperations.ZeroMemory(plainBytes);
        }
    }

    public void LockVault()
    {
        ZeroActiveVmk();
        _bridge.LockVault();
    }

    public PrivacyVaultSetupOutcome RecoverAndRotateVaultPassphrase(string recoveryKeyInput, string newPassphrase)
    {
        if (string.IsNullOrEmpty(newPassphrase))
        {
            throw new ArgumentException("New vault passphrase must not be empty.", nameof(newPassphrase));
        }
        if (string.IsNullOrWhiteSpace(recoveryKeyInput))
        {
            throw new ArgumentException("Recovery key must not be empty.", nameof(recoveryKeyInput));
        }

        var currentState = _recoveryStore.Load() ?? _cachedState;
        var existingItems = _envelopeStore.ListEncryptedItems();
        if (currentState is null && (existingItems.Count > 0 || !string.IsNullOrEmpty(_sealedDraftToken)))
        {
            throw new CryptographicVaultException("Privacy Vault recovery credentials have not been configured.");
        }

        byte[]? oldRecoveryBytes = null;
        byte[]? oldVmk = null;
        byte[]? newVmk = null;
        byte[]? newRecoveryBytes = null;
        byte[]? plainDraftBytes = null;
        byte[]? newPassphraseBytes = null;

        try
        {
            var decryptedItems = new List<(VaultEnvelopeItem Item, DecryptedInlineItemResult Decrypted)>(existingItems.Count);
            var decryptedRevisions = new List<(VaultEnvelopeRevision Revision, DecryptedInlineItemResult Decrypted)>();

            if (currentState is not null)
            {
                oldRecoveryBytes = RecoveryKeyCodec.Parse(recoveryKeyInput);
                oldVmk = E2eeVaultCrypto.UnwrapVmkWithRecoveryKey(oldRecoveryBytes, currentState.WrappedVmkByRecovery);
                if (!E2eeVaultCrypto.VerifyVaultKeyCheck(oldVmk, currentState.VaultKeyCheck))
                {
                    throw new CryptographicVaultException("Recovery key failed vault key check verification.");
                }

                foreach (var item in existingItems)
                {
                    var decItem = DecryptEnvelopeRecord(oldVmk, item.Id, item.ContentInline, item.EncryptionMeta);
                    decryptedItems.Add((item, decItem));

                    foreach (var rev in _envelopeStore.GetRevisions(item.Id))
                    {
                        var decRev = DecryptEnvelopeRecord(oldVmk, rev.ItemId, rev.ContentInline, rev.EncryptionMeta);
                        decryptedRevisions.Add((rev, decRev));
                    }
                }

                if (!string.IsNullOrEmpty(_sealedDraftToken))
                {
                    plainDraftBytes = E2eeVaultCrypto.OpenVersionedToken(oldVmk, _sealedDraftToken, SealedDraftAad);
                }
            }

            var rotated = _bridge.RecoverVaultWithRecoveryKey(recoveryKeyInput, newPassphrase);
            var nextKeyId = currentState is not null ? NextKeyId(currentState.ActiveKeyId) : "vk_2";

            newVmk = E2eeVaultCrypto.DeriveVaultMasterKey(newPassphrase, rotated.VaultKdfSalt);
            newRecoveryBytes = RecoveryKeyCodec.Parse(rotated.RecoveryKeyBase32);
            var newWrappedVmkByRecovery = E2eeVaultCrypto.WrapVmkWithRecoveryKey(newRecoveryBytes, newVmk);
            newPassphraseBytes = Encoding.UTF8.GetBytes(newPassphrase);
            var newWrappedBridgeSecret = E2eeVaultCrypto.SealVersionedToken(newVmk, newPassphraseBytes, BridgeSecretAad);

            if (decryptedItems.Count > 0 || decryptedRevisions.Count > 0)
            {
                var rekeyedItems = new List<VaultEnvelopeItem>(decryptedItems.Count);
                foreach (var (item, dec) in decryptedItems)
                {
                    var enc = E2eeVaultCrypto.EncryptInlineItem(newVmk, nextKeyId, item.Id, dec.Title, dec.ContentInline);
                    rekeyedItems.Add(item with
                    {
                        ContentInline = enc.ContentInline,
                        EncryptionMeta = enc.EncryptionMeta
                    });
                }

                var rekeyedRevisions = new List<VaultEnvelopeRevision>(decryptedRevisions.Count);
                foreach (var (rev, dec) in decryptedRevisions)
                {
                    var enc = E2eeVaultCrypto.EncryptInlineItem(newVmk, nextKeyId, rev.ItemId, dec.Title, dec.ContentInline);
                    rekeyedRevisions.Add(rev with
                    {
                        ContentInline = enc.ContentInline,
                        EncryptionMeta = enc.EncryptionMeta
                    });
                }

                _envelopeStore.ReplaceAllTransactional(rekeyedItems, rekeyedRevisions);
            }

            string? rekeyedDraftToken = _sealedDraftToken;
            if (plainDraftBytes is not null)
            {
                rekeyedDraftToken = E2eeVaultCrypto.SealVersionedToken(newVmk, plainDraftBytes, SealedDraftAad);
            }

            var nextState = new PersistedVaultRecoveryState(
                Version: "e2ee_v1",
                ActiveKeyId: nextKeyId,
                VaultKdfSalt: rotated.VaultKdfSalt,
                VaultKeyCheck: rotated.VaultKeyCheck,
                WrappedVmkByRecovery: newWrappedVmkByRecovery,
                WrappedBridgeSecretByVmk: newWrappedBridgeSecret);
            _recoveryStore.Save(nextState);
            _cachedState = nextState;
            _sealedDraftToken = rekeyedDraftToken;

            SetActiveVmk(newVmk);
            newVmk = null;

            return new PrivacyVaultSetupOutcome(
                rotated.VaultKdfSalt,
                rotated.VaultKeyCheck,
                rotated.RecoveryKeyMnemonic,
                rotated.RecoveryKeyBase32,
                nextKeyId);
        }
        catch
        {
            ZeroAndClear(ref newVmk);
            throw;
        }
        finally
        {
            ZeroAndClear(ref oldRecoveryBytes);
            ZeroAndClear(ref oldVmk);
            ZeroAndClear(ref newRecoveryBytes);
            ZeroAndClear(ref plainDraftBytes);
            ZeroAndClear(ref newPassphraseBytes);
        }
    }

    private static DecryptedInlineItemResult DecryptEnvelopeRecord(
        byte[] vmk,
        string itemId,
        string? contentInline,
        VaultEncryptionMeta encryptionMeta)
    {
        if (!string.IsNullOrEmpty(encryptionMeta.SourceItemId) &&
            !string.Equals(encryptionMeta.SourceItemId, itemId, StringComparison.Ordinal))
        {
            return E2eeVaultCrypto.DecryptConflictCopyInlineItem(
                vmk,
                itemId,
                encryptionMeta.SourceItemId,
                contentInline,
                encryptionMeta);
        }

        return E2eeVaultCrypto.DecryptInlineItem(vmk, itemId, contentInline, encryptionMeta);
    }

    public void Dispose()
    {
        ZeroActiveVmk();
    }

    private void SetActiveVmk(byte[] vmk)
    {
        ZeroActiveVmk();
        _activeVmk = vmk;
    }

    private byte[] DeriveFallbackDraftKeyFromPassphrase(string passphrase)
    {
        var salt = SHA256.HashData(
            Encoding.UTF8.GetBytes($"typica:fallback-passphrase-draft-salt:v1:{_bridge.WorkspaceIdentifier}"));
        var aad = Encoding.ASCII.GetBytes("typica:fallback-passphrase-draft-key:v1");
        var passBytes = Encoding.UTF8.GetBytes(passphrase);
        try
        {
            return E2eeVaultCrypto.DeriveArgon2idRaw(
                passBytes,
                salt[..E2eeVaultCrypto.SaltLength],
                aad,
                null,
                E2eeVaultCrypto.DefaultMemoryCostKib,
                E2eeVaultCrypto.DefaultTimeCost,
                E2eeVaultCrypto.DefaultParallelism,
                E2eeVaultCrypto.KeyLength);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(passBytes);
        }
    }

    private byte[] DeriveFallbackDraftKeyFromRecoveryKey(byte[] recoveryBytes)
    {
        var salt = SHA256.HashData(
            Encoding.UTF8.GetBytes($"typica:fallback-recovery-draft-salt:v1:{_bridge.WorkspaceIdentifier}"));
        var info = Encoding.ASCII.GetBytes("typica:fallback-recovery-draft-key:v1");
        return HKDF.DeriveKey(
            HashAlgorithmName.SHA256,
            recoveryBytes,
            E2eeVaultCrypto.KeyLength,
            salt,
            info);
    }

    private void ZeroActiveVmk()
    {
        ZeroAndClear(ref _activeVmk);
    }

    private static void ZeroAndClear(ref byte[]? buffer)
    {
        if (buffer is not null)
        {
            CryptographicOperations.ZeroMemory(buffer);
            buffer = null;
        }
    }

    private static string NextKeyId(string currentKeyId)
    {
        if (currentKeyId.StartsWith("vk_", StringComparison.Ordinal) &&
            int.TryParse(currentKeyId[3..], out var num))
        {
            return $"vk_{num + 1}";
        }
        return $"vk_{DateTimeOffset.UtcNow.ToUnixTimeSeconds()}";
    }
}

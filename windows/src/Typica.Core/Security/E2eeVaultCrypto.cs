using System.Buffers.Binary;
using System.Numerics;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json.Serialization;

namespace Typica.Core.Security;

public sealed class CryptographicVaultException : Exception
{
    public CryptographicVaultException(string message)
        : base(message)
    {
    }

    public CryptographicVaultException(string message, Exception innerException)
        : base(message, innerException)
    {
    }
}

public sealed record VaultEncryptionMeta(
    [property: JsonPropertyName("version")] string Version,
    [property: JsonPropertyName("key_id")] string KeyId,
    [property: JsonPropertyName("wrapped_dek")] string WrappedDek,
    [property: JsonPropertyName("nonce")] string? Nonce,
    [property: JsonPropertyName("encrypted_title")] string? EncryptedTitle,
    [property: JsonPropertyName("source_item_id")] string? SourceItemId);

public sealed record EncryptedInlineItemResult(
    string? ContentInline,
    VaultEncryptionMeta EncryptionMeta);

public sealed record DecryptedInlineItemResult(
    string Title,
    string? ContentInline);

public static class E2eeVaultCrypto
{
    public const int KeyLength = 32;
    public const int XNonceLength = 24;
    public const int SaltLength = 16;
    public const int TagLength = 16;
    public const int DefaultMemoryCostKib = 65_536;
    public const int DefaultTimeCost = 3;
    public const int DefaultParallelism = 1;

    private const string E2eeVersion = "e2ee_v1";
    private const string TokenPrefix = "v1.";
    private static readonly byte[] VaultKeyCheckMagic = Encoding.ASCII.GetBytes("typica-vault-key-check-v1");
    private static readonly byte[] RecoveryVmkAad = Encoding.ASCII.GetBytes("typica:recovery-vmk:v1");

    public static byte[] GenerateRandomKey()
    {
        var bytes = new byte[KeyLength];
        RandomNumberGenerator.Fill(bytes);
        return bytes;
    }

    public static string GenerateVaultSalt(
        int mCostKib = DefaultMemoryCostKib,
        int tCost = DefaultTimeCost,
        int pCost = DefaultParallelism)
    {
        ValidateKdfParams(mCostKib, tCost, pCost);
        var rawSalt = new byte[SaltLength];
        RandomNumberGenerator.Fill(rawSalt);
        return $"$argon2id$v=19$m={mCostKib},t={tCost},p={pCost}${Base64UrlCodec.Encode(rawSalt)}";
    }

    public static (int MCostKib, int TCost, int PCost, byte[] Salt) ParseVaultSalt(string vaultKdfSalt)
    {
        if (string.IsNullOrWhiteSpace(vaultKdfSalt))
        {
            throw new CryptographicVaultException("Vault KDF salt must not be empty.");
        }

        var parts = vaultKdfSalt.Split('$');
        if (parts.Length != 5 || parts[0].Length != 0 || parts[1] != "argon2id" || parts[2] != "v=19")
        {
            throw new CryptographicVaultException("Invalid Argon2id vault salt format.");
        }

        int? m = null;
        int? t = null;
        int? p = null;
        foreach (var pair in parts[3].Split(','))
        {
            var kv = pair.Split('=', 2);
            if (kv.Length != 2 || !int.TryParse(kv[1], out var val))
            {
                throw new CryptographicVaultException("Malformed Argon2id KDF parameter.");
            }
            switch (kv[0])
            {
                case "m" when m is null:
                    m = val;
                    break;
                case "t" when t is null:
                    t = val;
                    break;
                case "p" when p is null:
                    p = val;
                    break;
                default:
                    throw new CryptographicVaultException($"Unexpected Argon2id KDF parameter: {kv[0]}.");
            }
        }

        if (m is null || t is null || p is null)
        {
            throw new CryptographicVaultException("Incomplete Argon2id KDF parameters.");
        }

        ValidateKdfParams(m.Value, t.Value, p.Value);
        if (!Base64UrlCodec.TryDecode(parts[4], out var saltBytes) || saltBytes.Length < SaltLength)
        {
            throw new CryptographicVaultException("Invalid Argon2id base64url salt bytes.");
        }

        return (m.Value, t.Value, p.Value, saltBytes);
    }

    public static byte[] DeriveVaultMasterKey(string passphrase, string vaultKdfSalt)
    {
        if (passphrase is null)
        {
            throw new ArgumentNullException(nameof(passphrase));
        }
        var (m, t, p, salt) = ParseVaultSalt(vaultKdfSalt);
        var passBytes = Encoding.UTF8.GetBytes(passphrase);
        try
        {
            return DeriveArgon2idRaw(passBytes, salt, null, null, m, t, p, KeyLength);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(passBytes);
        }
    }

    public static string CreateVaultKeyCheck(byte[] vmk)
    {
        ValidateKeyLength(vmk, nameof(vmk));
        return SealVersionedToken(vmk, VaultKeyCheckMagic, VaultKeyCheckMagic);
    }

    public static bool VerifyVaultKeyCheck(byte[] vmk, string token)
    {
        if (vmk is null || vmk.Length != KeyLength || string.IsNullOrEmpty(token))
        {
            return false;
        }
        if (!token.StartsWith(TokenPrefix, StringComparison.Ordinal))
        {
            throw new CryptographicVaultException("Invalid vault key check token prefix.");
        }
        try
        {
            var plain = OpenVersionedToken(vmk, token, VaultKeyCheckMagic);
            return CryptographicOperations.FixedTimeEquals(plain, VaultKeyCheckMagic);
        }
        catch (CryptographicVaultException)
        {
            return false;
        }
    }

    public static string WrapVmkWithRecoveryKey(byte[] recoveryKey, byte[] vmk)
    {
        ValidateKeyLength(recoveryKey, nameof(recoveryKey));
        ValidateKeyLength(vmk, nameof(vmk));
        return SealVersionedToken(recoveryKey, vmk, RecoveryVmkAad);
    }

    public static byte[] UnwrapVmkWithRecoveryKey(byte[] recoveryKey, string wrappedVmk)
    {
        ValidateKeyLength(recoveryKey, nameof(recoveryKey));
        var raw = OpenVersionedToken(recoveryKey, wrappedVmk, RecoveryVmkAad);
        if (raw.Length != KeyLength)
        {
            CryptographicOperations.ZeroMemory(raw);
            throw new CryptographicVaultException("Unwrapped VMK has invalid length.");
        }
        return raw;
    }

    public static string SealVersionedToken(byte[] key, ReadOnlySpan<byte> plaintext, ReadOnlySpan<byte> aad)
    {
        ValidateKeyLength(key, nameof(key));
        var nonce = new byte[XNonceLength];
        RandomNumberGenerator.Fill(nonce);
        var cipher = XChaCha20Poly1305Encrypt(key, nonce, plaintext, aad);
        var combined = new byte[XNonceLength + cipher.Length];
        Buffer.BlockCopy(nonce, 0, combined, 0, XNonceLength);
        Buffer.BlockCopy(cipher, 0, combined, XNonceLength, cipher.Length);
        return $"{TokenPrefix}{Base64UrlCodec.Encode(combined)}";
    }

    public static byte[] OpenVersionedToken(byte[] key, string token, ReadOnlySpan<byte> aad)
    {
        ValidateKeyLength(key, nameof(key));
        if (string.IsNullOrEmpty(token) || !token.StartsWith(TokenPrefix, StringComparison.Ordinal))
        {
            throw new CryptographicVaultException("Invalid versioned token prefix.");
        }
        if (!Base64UrlCodec.TryDecode(token[TokenPrefix.Length..], out var combined) ||
            combined.Length < XNonceLength + TagLength)
        {
            throw new CryptographicVaultException("Malformed versioned ciphertext payload.");
        }

        var nonce = combined.AsSpan(0, XNonceLength);
        var cipher = combined.AsSpan(XNonceLength);
        return XChaCha20Poly1305Decrypt(key, nonce, cipher, aad);
    }

    public static EncryptedInlineItemResult EncryptInlineItem(
        byte[] vmk,
        string keyId,
        string itemId,
        string title,
        string? contentInline)
    {
        ValidateKeyLength(vmk, nameof(vmk));
        ArgumentException.ThrowIfNullOrWhiteSpace(keyId);
        ValidateItemId(itemId);

        var dek = GenerateRandomKey();
        try
        {
            var wrappedDek = SealVersionedToken(vmk, dek, Encoding.UTF8.GetBytes($"typica:dek:v1:{itemId}"));
            var encryptedTitle = SealVersionedToken(
                dek,
                Encoding.UTF8.GetBytes(title ?? string.Empty),
                Encoding.UTF8.GetBytes($"typica:title:v1:{itemId}"));

            string? encodedContent = null;
            string? encodedNonce = null;
            if (contentInline is not null)
            {
                var nonce = new byte[XNonceLength];
                RandomNumberGenerator.Fill(nonce);
                var plainBytes = Encoding.UTF8.GetBytes(contentInline);
                try
                {
                    var cipher = XChaCha20Poly1305Encrypt(dek, nonce, plainBytes, Encoding.UTF8.GetBytes(itemId));
                    encodedContent = Convert.ToBase64String(cipher);
                    encodedNonce = Convert.ToBase64String(nonce);
                }
                finally
                {
                    CryptographicOperations.ZeroMemory(plainBytes);
                }
            }

            return new EncryptedInlineItemResult(
                encodedContent,
                new VaultEncryptionMeta(
                    E2eeVersion,
                    keyId,
                    wrappedDek,
                    encodedNonce,
                    encryptedTitle,
                    null));
        }
        finally
        {
            CryptographicOperations.ZeroMemory(dek);
        }
    }

    public static DecryptedInlineItemResult DecryptInlineItem(
        byte[] vmk,
        string itemId,
        string? encryptedContentInline,
        VaultEncryptionMeta encryptionMeta)
    {
        ValidateKeyLength(vmk, nameof(vmk));
        ValidateItemId(itemId);
        ArgumentNullException.ThrowIfNull(encryptionMeta);

        if (!string.Equals(encryptionMeta.Version, E2eeVersion, StringComparison.Ordinal))
        {
            throw new CryptographicVaultException("Unsupported encryption version.");
        }
        if (encryptionMeta.SourceItemId is not null &&
            !string.Equals(encryptionMeta.SourceItemId, itemId, StringComparison.Ordinal))
        {
            throw new CryptographicVaultException("SourceItemId mismatch requires conflict copy decryption.");
        }

        var dek = OpenVersionedToken(
            vmk,
            encryptionMeta.WrappedDek,
            Encoding.UTF8.GetBytes($"typica:dek:v1:{itemId}"));
        if (dek.Length != KeyLength)
        {
            CryptographicOperations.ZeroMemory(dek);
            throw new CryptographicVaultException("Unwrapped item DEK has invalid length.");
        }

        try
        {
            return DecryptWithDek(dek, itemId, encryptedContentInline, encryptionMeta);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(dek);
        }
    }

    public static DecryptedInlineItemResult DecryptConflictCopyInlineItem(
        byte[] vmk,
        string conflictItemId,
        string expectedSourceItemId,
        string? encryptedContentInline,
        VaultEncryptionMeta encryptionMeta)
    {
        ValidateKeyLength(vmk, nameof(vmk));
        ValidateItemId(conflictItemId);
        ValidateItemId(expectedSourceItemId);
        ArgumentNullException.ThrowIfNull(encryptionMeta);

        if (string.Equals(conflictItemId, expectedSourceItemId, StringComparison.Ordinal))
        {
            throw new CryptographicVaultException("Conflict item ID must differ from source item ID.");
        }
        if (!string.Equals(encryptionMeta.Version, E2eeVersion, StringComparison.Ordinal))
        {
            throw new CryptographicVaultException("Unsupported encryption version.");
        }
        if (!string.Equals(encryptionMeta.SourceItemId, expectedSourceItemId, StringComparison.Ordinal))
        {
            throw new CryptographicVaultException("Conflict copy source_item_id does not match expected source ID.");
        }

        var dek = OpenVersionedToken(
            vmk,
            encryptionMeta.WrappedDek,
            Encoding.UTF8.GetBytes($"typica:dek:v1:{expectedSourceItemId}"));
        if (dek.Length != KeyLength)
        {
            CryptographicOperations.ZeroMemory(dek);
            throw new CryptographicVaultException("Unwrapped item DEK has invalid length.");
        }

        try
        {
            return DecryptWithDek(dek, expectedSourceItemId, encryptedContentInline, encryptionMeta);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(dek);
        }
    }

    public static (DecryptedInlineItemResult Decrypted, EncryptedInlineItemResult Rekeyed) RekeyConflictCopyInlineItem(
        byte[] oldVmk,
        byte[] newVmk,
        string newKeyId,
        string conflictItemId,
        string expectedSourceItemId,
        string? encryptedContentInline,
        VaultEncryptionMeta encryptionMeta)
    {
        var decrypted = DecryptConflictCopyInlineItem(
            oldVmk,
            conflictItemId,
            expectedSourceItemId,
            encryptedContentInline,
            encryptionMeta);
        var rekeyed = EncryptInlineItem(
            newVmk,
            newKeyId,
            conflictItemId,
            decrypted.Title,
            decrypted.ContentInline);
        return (decrypted, rekeyed);
    }

    public static (DecryptedInlineItemResult Decrypted, EncryptedInlineItemResult Rekeyed) RekeyInlineItem(
        byte[] oldVmk,
        byte[] newVmk,
        string newKeyId,
        string itemId,
        string? encryptedContentInline,
        VaultEncryptionMeta encryptionMeta)
    {
        if (!string.IsNullOrEmpty(encryptionMeta.SourceItemId) &&
            !string.Equals(encryptionMeta.SourceItemId, itemId, StringComparison.Ordinal))
        {
            return RekeyConflictCopyInlineItem(
                oldVmk,
                newVmk,
                newKeyId,
                itemId,
                encryptionMeta.SourceItemId,
                encryptedContentInline,
                encryptionMeta);
        }

        var decrypted = DecryptInlineItem(oldVmk, itemId, encryptedContentInline, encryptionMeta);
        var rekeyed = EncryptInlineItem(newVmk, newKeyId, itemId, decrypted.Title, decrypted.ContentInline);
        return (decrypted, rekeyed);
    }

    public static byte[] XChaCha20Poly1305Encrypt(
        ReadOnlySpan<byte> key,
        ReadOnlySpan<byte> xnonce,
        ReadOnlySpan<byte> plaintext,
        ReadOnlySpan<byte> aad)
    {
        if (key.Length != KeyLength)
        {
            throw new CryptographicVaultException($"Key must be {KeyLength} bytes.");
        }
        if (xnonce.Length != XNonceLength)
        {
            throw new CryptographicVaultException($"Nonce must be {XNonceLength} bytes.");
        }

        Span<byte> subkey = stackalloc byte[KeyLength];
        Span<byte> chachaNonce = stackalloc byte[12];
        Span<byte> otk = stackalloc byte[64];
        try
        {
            HChaCha20(key, xnonce[..16], subkey);
            chachaNonce[..4].Clear();
            xnonce[16..24].CopyTo(chachaNonce[4..12]);

            ChaCha20Block(subkey, 0, chachaNonce, otk);
            var output = new byte[plaintext.Length + TagLength];
            ChaCha20Xor(subkey, 1, chachaNonce, plaintext, output.AsSpan(0, plaintext.Length));
            ComputePoly1305Tag(otk[..32], aad, output.AsSpan(0, plaintext.Length), output.AsSpan(plaintext.Length, TagLength));
            return output;
        }
        finally
        {
            CryptographicOperations.ZeroMemory(subkey);
            CryptographicOperations.ZeroMemory(otk);
        }
    }

    public static byte[] XChaCha20Poly1305Decrypt(
        ReadOnlySpan<byte> key,
        ReadOnlySpan<byte> xnonce,
        ReadOnlySpan<byte> ciphertextWithTag,
        ReadOnlySpan<byte> aad)
    {
        if (key.Length != KeyLength)
        {
            throw new CryptographicVaultException($"Key must be {KeyLength} bytes.");
        }
        if (xnonce.Length != XNonceLength)
        {
            throw new CryptographicVaultException($"Nonce must be {XNonceLength} bytes.");
        }
        if (ciphertextWithTag.Length < TagLength)
        {
            throw new CryptographicVaultException("Ciphertext shorter than authentication tag.");
        }

        var cipherLen = ciphertextWithTag.Length - TagLength;
        var cipher = ciphertextWithTag[..cipherLen];
        var providedTag = ciphertextWithTag[cipherLen..];

        Span<byte> subkey = stackalloc byte[KeyLength];
        Span<byte> chachaNonce = stackalloc byte[12];
        Span<byte> otk = stackalloc byte[64];
        Span<byte> computedTag = stackalloc byte[TagLength];
        try
        {
            HChaCha20(key, xnonce[..16], subkey);
            chachaNonce[..4].Clear();
            xnonce[16..24].CopyTo(chachaNonce[4..12]);

            ChaCha20Block(subkey, 0, chachaNonce, otk);
            ComputePoly1305Tag(otk[..32], aad, cipher, computedTag);
            if (!CryptographicOperations.FixedTimeEquals(providedTag, computedTag))
            {
                throw new CryptographicVaultException("Ciphertext authentication tag mismatch.");
            }

            var plaintext = new byte[cipherLen];
            ChaCha20Xor(subkey, 1, chachaNonce, cipher, plaintext);
            return plaintext;
        }
        finally
        {
            CryptographicOperations.ZeroMemory(subkey);
            CryptographicOperations.ZeroMemory(otk);
            CryptographicOperations.ZeroMemory(computedTag);
        }
    }

    public static byte[] DeriveArgon2idRaw(
        byte[] password,
        byte[] salt,
        byte[]? associatedData = null,
        byte[]? secret = null,
        int mCostKib = DefaultMemoryCostKib,
        int tCost = DefaultTimeCost,
        int pCost = DefaultParallelism,
        int outputLength = KeyLength)
    {
        ArgumentNullException.ThrowIfNull(password);
        ArgumentNullException.ThrowIfNull(salt);
        if (salt.Length < 8)
        {
            throw new CryptographicVaultException("Argon2id salt must be at least 8 bytes.");
        }
        ValidateKdfParams(mCostKib, tCost, pCost);
        if (outputLength < 4)
        {
            throw new CryptographicVaultException("Argon2id output length must be at least 4 bytes.");
        }

        var lanes = pCost;
        var memoryBlocks = (mCostKib / (4 * lanes)) * (4 * lanes);
        if (memoryBlocks < 8 * lanes)
        {
            memoryBlocks = 8 * lanes;
        }
        var laneLength = memoryBlocks / lanes;
        var segmentLength = laneLength / 4;

        var h0 = ComputeArgon2InitialDigest(
            lanes,
            outputLength,
            mCostKib,
            tCost,
            argon2Type: 2,
            password,
            salt,
            secret ?? [],
            associatedData ?? []);

        var memory = new ulong[memoryBlocks * 128];
        var tempBlock = new ulong[128];
        var nextBlock = new ulong[128];
        var addressBlock = new ulong[128];
        var inputBlock = new ulong[128];
        var zeroBlock = new ulong[128];
        var intermediateAddress = new ulong[128];

        try
        {
            var seed = new byte[72];
            Buffer.BlockCopy(h0, 0, seed, 0, 64);

            for (var lane = 0; lane < lanes; lane++)
            {
                BinaryPrimitives.WriteInt32LittleEndian(seed.AsSpan(64, 4), 0);
                BinaryPrimitives.WriteInt32LittleEndian(seed.AsSpan(68, 4), lane);
                HashVariableLengthToBlock(seed, memory.AsSpan(lane * laneLength * 128, 128));

                BinaryPrimitives.WriteInt32LittleEndian(seed.AsSpan(64, 4), 1);
                BinaryPrimitives.WriteInt32LittleEndian(seed.AsSpan(68, 4), lane);
                HashVariableLengthToBlock(seed, memory.AsSpan((lane * laneLength + 1) * 128, 128));
            }
            CryptographicOperations.ZeroMemory(seed);

            for (var pass = 0; pass < tCost; pass++)
            {
                for (var slice = 0; slice < 4; slice++)
                {
                    var dataIndependent = pass == 0 && slice < 2;
                    var startingIndex = (pass == 0 && slice == 0) ? 2 : 0;

                    for (var lane = 0; lane < lanes; lane++)
                    {
                        var addrCounter = 0;
                        if (dataIndependent)
                        {
                            Array.Clear(inputBlock);
                            inputBlock[0] = (ulong)pass;
                            inputBlock[1] = (ulong)lane;
                            inputBlock[2] = (ulong)slice;
                            inputBlock[3] = (ulong)memoryBlocks;
                            inputBlock[4] = (ulong)tCost;
                            inputBlock[5] = 2UL;
                        }

                        for (var idx = startingIndex; idx < segmentLength; idx++)
                        {
                            var currOffset = slice * segmentLength + idx;
                            var prevOffset = currOffset == 0 ? laneLength - 1 : currOffset - 1;

                            ulong rand64;
                            if (dataIndependent)
                            {
                                var addrSlot = idx % 128;
                                if (addrSlot == 0 || (pass == 0 && slice == 0 && idx == 2))
                                {
                                    addrCounter++;
                                    inputBlock[6] = (ulong)addrCounter;
                                    Argon2Compress(zeroBlock, inputBlock, intermediateAddress);
                                    Argon2Compress(zeroBlock, intermediateAddress, addressBlock);
                                }
                                rand64 = addressBlock[addrSlot];
                            }
                            else
                            {
                                rand64 = memory[(lane * laneLength + prevOffset) * 128];
                            }

                            var j1 = (uint)(rand64 & 0xFFFFFFFFUL);
                            var j2 = (uint)(rand64 >> 32);
                            var refLane = (pass == 0 && slice == 0) ? lane : (int)(j2 % (uint)lanes);

                            int referenceAreaSize;
                            if (pass == 0)
                            {
                                if (slice == 0)
                                {
                                    referenceAreaSize = idx - 1;
                                }
                                else if (refLane == lane)
                                {
                                    referenceAreaSize = slice * segmentLength + idx - 1;
                                }
                                else
                                {
                                    referenceAreaSize = slice * segmentLength - (idx == 0 ? 1 : 0);
                                }
                            }
                            else
                            {
                                if (refLane == lane)
                                {
                                    referenceAreaSize = laneLength - segmentLength + idx - 1;
                                }
                                else
                                {
                                    referenceAreaSize = laneLength - segmentLength - (idx == 0 ? 1 : 0);
                                }
                            }

                            var x = ((ulong)j1 * (ulong)j1) >> 32;
                            var y = ((ulong)referenceAreaSize * x) >> 32;
                            var relPos = (ulong)referenceAreaSize - 1UL - y;
                            var startPos = (pass == 0 || slice == 3) ? 0 : (slice + 1) * segmentLength;
                            var refIndex = (int)(((ulong)startPos + relPos) % (ulong)laneLength);

                            var prevSpan = memory.AsSpan((lane * laneLength + prevOffset) * 128, 128);
                            var refSpan = memory.AsSpan((refLane * laneLength + refIndex) * 128, 128);
                            var currSpan = memory.AsSpan((lane * laneLength + currOffset) * 128, 128);

                            Argon2Compress(prevSpan, refSpan, nextBlock);
                            if (pass == 0)
                            {
                                nextBlock.AsSpan().CopyTo(currSpan);
                            }
                            else
                            {
                                for (var w = 0; w < 128; w++)
                                {
                                    currSpan[w] ^= nextBlock[w];
                                }
                            }
                        }
                    }
                }
            }

            Array.Clear(tempBlock);
            for (var lane = 0; lane < lanes; lane++)
            {
                var lastSpan = memory.AsSpan((lane * laneLength + laneLength - 1) * 128, 128);
                for (var w = 0; w < 128; w++)
                {
                    tempBlock[w] ^= lastSpan[w];
                }
            }

            var finalBytes = new byte[1024];
            for (var w = 0; w < 128; w++)
            {
                BinaryPrimitives.WriteUInt64LittleEndian(finalBytes.AsSpan(w * 8, 8), tempBlock[w]);
            }

            try
            {
                return HashVariableLength(finalBytes, outputLength);
            }
            finally
            {
                CryptographicOperations.ZeroMemory(finalBytes);
            }
        }
        finally
        {
            CryptographicOperations.ZeroMemory(h0);
            Array.Clear(memory);
            Array.Clear(tempBlock);
            Array.Clear(nextBlock);
            Array.Clear(addressBlock);
            Array.Clear(inputBlock);
            Array.Clear(intermediateAddress);
        }
    }

    private static DecryptedInlineItemResult DecryptWithDek(
        byte[] dek,
        string aadItemId,
        string? encryptedContentInline,
        VaultEncryptionMeta encryptionMeta)
    {
        var title = string.Empty;
        if (encryptionMeta.EncryptedTitle is not null)
        {
            var rawTitle = OpenVersionedToken(
                dek,
                encryptionMeta.EncryptedTitle,
                Encoding.UTF8.GetBytes($"typica:title:v1:{aadItemId}"));
            try
            {
                title = Encoding.UTF8.GetString(rawTitle);
            }
            finally
            {
                CryptographicOperations.ZeroMemory(rawTitle);
            }
        }

        string? contentInline = null;
        if (encryptedContentInline is not null && encryptionMeta.Nonce is not null)
        {
            byte[] nonceBytes;
            byte[] cipherBytes;
            try
            {
                nonceBytes = Convert.FromBase64String(encryptionMeta.Nonce);
                cipherBytes = Convert.FromBase64String(encryptedContentInline);
            }
            catch (FormatException ex)
            {
                throw new CryptographicVaultException("Invalid base64 ciphertext or nonce.", ex);
            }

            var plainBytes = XChaCha20Poly1305Decrypt(dek, nonceBytes, cipherBytes, Encoding.UTF8.GetBytes(aadItemId));
            try
            {
                contentInline = Encoding.UTF8.GetString(plainBytes);
            }
            finally
            {
                CryptographicOperations.ZeroMemory(plainBytes);
            }
        }
        else if (encryptedContentInline is not null || encryptionMeta.Nonce is not null)
        {
            throw new CryptographicVaultException("Inconsistent encrypted inline content and nonce presence.");
        }

        return new DecryptedInlineItemResult(title, contentInline);
    }

    private static void ValidateKeyLength(byte[] key, string paramName)
    {
        if (key is null || key.Length != KeyLength)
        {
            throw new CryptographicVaultException($"{paramName} must be exactly {KeyLength} bytes.");
        }
    }

    private static void ValidateItemId(string itemId)
    {
        if (string.IsNullOrEmpty(itemId))
        {
            throw new CryptographicVaultException("Item ID must not be empty.");
        }
    }

    private static void ValidateKdfParams(int mCostKib, int tCost, int pCost)
    {
        if (pCost <= 0 || mCostKib < 8 * pCost || tCost <= 0)
        {
            throw new CryptographicVaultException("Invalid Argon2id KDF cost parameters.");
        }
    }

    private static void HChaCha20(ReadOnlySpan<byte> key, ReadOnlySpan<byte> nonce16, Span<byte> subkey)
    {
        Span<uint> x = stackalloc uint[16];
        x[0] = 0x61707865u;
        x[1] = 0x3320646eu;
        x[2] = 0x79622d32u;
        x[3] = 0x6b206574u;
        for (var i = 0; i < 8; i++)
        {
            x[4 + i] = BinaryPrimitives.ReadUInt32LittleEndian(key.Slice(i * 4, 4));
        }
        for (var i = 0; i < 4; i++)
        {
            x[12 + i] = BinaryPrimitives.ReadUInt32LittleEndian(nonce16.Slice(i * 4, 4));
        }

        for (var r = 0; r < 10; r++)
        {
            ChaChaQuarterRound(ref x[0], ref x[4], ref x[8], ref x[12]);
            ChaChaQuarterRound(ref x[1], ref x[5], ref x[9], ref x[13]);
            ChaChaQuarterRound(ref x[2], ref x[6], ref x[10], ref x[14]);
            ChaChaQuarterRound(ref x[3], ref x[7], ref x[11], ref x[15]);
            ChaChaQuarterRound(ref x[0], ref x[5], ref x[10], ref x[15]);
            ChaChaQuarterRound(ref x[1], ref x[6], ref x[11], ref x[12]);
            ChaChaQuarterRound(ref x[2], ref x[7], ref x[8], ref x[13]);
            ChaChaQuarterRound(ref x[3], ref x[4], ref x[9], ref x[14]);
        }

        for (var i = 0; i < 4; i++)
        {
            BinaryPrimitives.WriteUInt32LittleEndian(subkey.Slice(i * 4, 4), x[i]);
            BinaryPrimitives.WriteUInt32LittleEndian(subkey.Slice(16 + i * 4, 4), x[12 + i]);
        }
    }

    private static void ChaCha20Xor(
        ReadOnlySpan<byte> key,
        uint initialCounter,
        ReadOnlySpan<byte> nonce12,
        ReadOnlySpan<byte> input,
        Span<byte> output)
    {
        Span<byte> block = stackalloc byte[64];
        var offset = 0;
        var counter = initialCounter;
        while (offset < input.Length)
        {
            ChaCha20Block(key, counter++, nonce12, block);
            var chunk = Math.Min(64, input.Length - offset);
            for (var i = 0; i < chunk; i++)
            {
                output[offset + i] = (byte)(input[offset + i] ^ block[i]);
            }
            offset += chunk;
        }
        CryptographicOperations.ZeroMemory(block);
    }

    private static void ChaCha20Block(ReadOnlySpan<byte> key, uint counter, ReadOnlySpan<byte> nonce12, Span<byte> output64)
    {
        Span<uint> initial = stackalloc uint[16];
        Span<uint> state = stackalloc uint[16];

        initial[0] = 0x61707865u;
        initial[1] = 0x3320646eu;
        initial[2] = 0x79622d32u;
        initial[3] = 0x6b206574u;
        for (var i = 0; i < 8; i++)
        {
            initial[4 + i] = BinaryPrimitives.ReadUInt32LittleEndian(key.Slice(i * 4, 4));
        }
        initial[12] = counter;
        for (var i = 0; i < 3; i++)
        {
            initial[13 + i] = BinaryPrimitives.ReadUInt32LittleEndian(nonce12.Slice(i * 4, 4));
        }
        initial.CopyTo(state);

        for (var r = 0; r < 10; r++)
        {
            ChaChaQuarterRound(ref state[0], ref state[4], ref state[8], ref state[12]);
            ChaChaQuarterRound(ref state[1], ref state[5], ref state[9], ref state[13]);
            ChaChaQuarterRound(ref state[2], ref state[6], ref state[10], ref state[14]);
            ChaChaQuarterRound(ref state[3], ref state[7], ref state[11], ref state[15]);
            ChaChaQuarterRound(ref state[0], ref state[5], ref state[10], ref state[15]);
            ChaChaQuarterRound(ref state[1], ref state[6], ref state[11], ref state[12]);
            ChaChaQuarterRound(ref state[2], ref state[7], ref state[8], ref state[13]);
            ChaChaQuarterRound(ref state[3], ref state[4], ref state[9], ref state[14]);
        }

        for (var i = 0; i < 16; i++)
        {
            BinaryPrimitives.WriteUInt32LittleEndian(output64.Slice(i * 4, 4), unchecked(state[i] + initial[i]));
        }
    }

    private static void ChaChaQuarterRound(ref uint a, ref uint b, ref uint c, ref uint d)
    {
        a = unchecked(a + b);
        d = BitOperations.RotateLeft(d ^ a, 16);
        c = unchecked(c + d);
        b = BitOperations.RotateLeft(b ^ c, 12);
        a = unchecked(a + b);
        d = BitOperations.RotateLeft(d ^ a, 8);
        c = unchecked(c + d);
        b = BitOperations.RotateLeft(b ^ c, 7);
    }

    private static void ComputePoly1305Tag(
        ReadOnlySpan<byte> otk32,
        ReadOnlySpan<byte> aad,
        ReadOnlySpan<byte> ciphertext,
        Span<byte> tagOut16)
    {
        Span<byte> clampedR = stackalloc byte[16];
        otk32[..16].CopyTo(clampedR);
        clampedR[3] &= 15;
        clampedR[7] &= 15;
        clampedR[11] &= 15;
        clampedR[15] &= 15;
        clampedR[4] &= 252;
        clampedR[8] &= 252;
        clampedR[12] &= 252;

        var r = new BigInteger(clampedR, isUnsigned: true, isBigEndian: false);
        var s = new BigInteger(otk32.Slice(16, 16), isUnsigned: true, isBigEndian: false);
        var p = (BigInteger.One << 130) - 5;
        var acc = BigInteger.Zero;

        void FeedPadded16(ReadOnlySpan<byte> data)
        {
            Span<byte> block = stackalloc byte[17];
            var offset = 0;
            while (offset < data.Length)
            {
                block.Clear();
                var take = Math.Min(16, data.Length - offset);
                data.Slice(offset, take).CopyTo(block);
                block[16] = 1;
                var n = new BigInteger(block, isUnsigned: true, isBigEndian: false);
                acc = ((acc + n) * r) % p;
                offset += take;
            }
        }

        FeedPadded16(aad);
        FeedPadded16(ciphertext);

        Span<byte> lengthsBlock = stackalloc byte[17];
        BinaryPrimitives.WriteUInt64LittleEndian(lengthsBlock[..8], (ulong)aad.Length);
        BinaryPrimitives.WriteUInt64LittleEndian(lengthsBlock.Slice(8, 8), (ulong)ciphertext.Length);
        lengthsBlock[16] = 1;
        acc = ((acc + new BigInteger(lengthsBlock, isUnsigned: true, isBigEndian: false)) * r) % p;

        var tag = acc + s;
        Span<byte> tagFull = stackalloc byte[32];
        tagFull.Clear();
        tag.TryWriteBytes(tagFull, out _, isUnsigned: true, isBigEndian: false);
        tagFull[..16].CopyTo(tagOut16);
    }

    private static byte[] ComputeArgon2InitialDigest(
        int p,
        int tOut,
        int mKib,
        int tCost,
        int versionType,
        byte[] pwd,
        byte[] salt,
        byte[] secret,
        byte[] aad)
    {
        var total = 24 + 4 + pwd.Length + 4 + salt.Length + 4 + secret.Length + 4 + aad.Length;
        var buf = new byte[total];
        var offset = 0;

        void WriteU32(int v)
        {
            BinaryPrimitives.WriteInt32LittleEndian(buf.AsSpan(offset, 4), v);
            offset += 4;
        }

        void WriteBytesWithLen(byte[] data)
        {
            WriteU32(data.Length);
            if (data.Length > 0)
            {
                Buffer.BlockCopy(data, 0, buf, offset, data.Length);
                offset += data.Length;
            }
        }

        WriteU32(p);
        WriteU32(tOut);
        WriteU32(mKib);
        WriteU32(tCost);
        WriteU32(0x13);
        WriteU32(versionType);
        WriteBytesWithLen(pwd);
        WriteBytesWithLen(salt);
        WriteBytesWithLen(secret);
        WriteBytesWithLen(aad);

        try
        {
            return Blake2bHash(buf, 64);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(buf);
        }
    }

    private static void HashVariableLengthToBlock(ReadOnlySpan<byte> input72, Span<ulong> out128)
    {
        var bytes = HashVariableLength(input72, 1024);
        for (var i = 0; i < 128; i++)
        {
            out128[i] = BinaryPrimitives.ReadUInt64LittleEndian(bytes.AsSpan(i * 8, 8));
        }
        CryptographicOperations.ZeroMemory(bytes);
    }

    private static byte[] HashVariableLength(ReadOnlySpan<byte> input, int outLen)
    {
        var prefixed = new byte[4 + input.Length];
        BinaryPrimitives.WriteInt32LittleEndian(prefixed.AsSpan(0, 4), outLen);
        input.CopyTo(prefixed.AsSpan(4));

        try
        {
            if (outLen <= 64)
            {
                return Blake2bHash(prefixed, outLen);
            }

            var output = new byte[outLen];
            var vPrev = Blake2bHash(prefixed, 64);
            Buffer.BlockCopy(vPrev, 0, output, 0, 32);
            var outOffset = 32;

            while (outLen - outOffset > 64)
            {
                var vNext = Blake2bHash(vPrev, 64);
                CryptographicOperations.ZeroMemory(vPrev);
                vPrev = vNext;
                Buffer.BlockCopy(vPrev, 0, output, outOffset, 32);
                outOffset += 32;
            }

            var finalChunk = Blake2bHash(vPrev, outLen - outOffset);
            CryptographicOperations.ZeroMemory(vPrev);
            Buffer.BlockCopy(finalChunk, 0, output, outOffset, finalChunk.Length);
            CryptographicOperations.ZeroMemory(finalChunk);
            return output;
        }
        finally
        {
            CryptographicOperations.ZeroMemory(prefixed);
        }
    }

    private static void Argon2Compress(
        ReadOnlySpan<ulong> x,
        ReadOnlySpan<ulong> y,
        Span<ulong> output)
    {
        Span<ulong> r = stackalloc ulong[128];
        Span<ulong> z = stackalloc ulong[128];

        for (var i = 0; i < 128; i++)
        {
            r[i] = x[i] ^ y[i];
            z[i] = r[i];
        }

        for (var i = 0; i < 8; i++)
        {
            var o = i * 16;
            Argon2Permutation(
                ref z[o + 0], ref z[o + 1], ref z[o + 2], ref z[o + 3],
                ref z[o + 4], ref z[o + 5], ref z[o + 6], ref z[o + 7],
                ref z[o + 8], ref z[o + 9], ref z[o + 10], ref z[o + 11],
                ref z[o + 12], ref z[o + 13], ref z[o + 14], ref z[o + 15]);
        }

        for (var i = 0; i < 8; i++)
        {
            var c = i * 2;
            Argon2Permutation(
                ref z[c + 0], ref z[c + 1], ref z[c + 16], ref z[c + 17],
                ref z[c + 32], ref z[c + 33], ref z[c + 48], ref z[c + 49],
                ref z[c + 64], ref z[c + 65], ref z[c + 80], ref z[c + 81],
                ref z[c + 96], ref z[c + 97], ref z[c + 112], ref z[c + 113]);
        }

        for (var i = 0; i < 128; i++)
        {
            output[i] = r[i] ^ z[i];
        }
    }

    private static void Argon2Permutation(
        ref ulong v0, ref ulong v1, ref ulong v2, ref ulong v3,
        ref ulong v4, ref ulong v5, ref ulong v6, ref ulong v7,
        ref ulong v8, ref ulong v9, ref ulong v10, ref ulong v11,
        ref ulong v12, ref ulong v13, ref ulong v14, ref ulong v15)
    {
        Argon2Gb(ref v0, ref v4, ref v8, ref v12);
        Argon2Gb(ref v1, ref v5, ref v9, ref v13);
        Argon2Gb(ref v2, ref v6, ref v10, ref v14);
        Argon2Gb(ref v3, ref v7, ref v11, ref v15);
        Argon2Gb(ref v0, ref v5, ref v10, ref v15);
        Argon2Gb(ref v1, ref v6, ref v11, ref v12);
        Argon2Gb(ref v2, ref v7, ref v8, ref v13);
        Argon2Gb(ref v3, ref v4, ref v9, ref v14);
    }

    private static void Argon2Gb(ref ulong a, ref ulong b, ref ulong c, ref ulong d)
    {
        a = unchecked(a + b + 2UL * ((ulong)(uint)a * (ulong)(uint)b));
        d = BitOperations.RotateRight(d ^ a, 32);
        c = unchecked(c + d + 2UL * ((ulong)(uint)c * (ulong)(uint)d));
        b = BitOperations.RotateRight(b ^ c, 24);
        a = unchecked(a + b + 2UL * ((ulong)(uint)a * (ulong)(uint)b));
        d = BitOperations.RotateRight(d ^ a, 16);
        c = unchecked(c + d + 2UL * ((ulong)(uint)c * (ulong)(uint)d));
        b = BitOperations.RotateRight(b ^ c, 63);
    }

    private static readonly ulong[] Blake2bIv =
    [
        0x6a09e667f3bcc908UL, 0xbb67ae8584caa73bUL,
        0x3c6ef372fe94f82bUL, 0xa54ff53a5f1d36f1UL,
        0x510e527fade682d1UL, 0x9b05688c2b3e6c1fUL,
        0x1f83d9abfb41bd6bUL, 0x5be0cd19137e2179UL
    ];

    private static readonly int[,] Blake2bSigma =
    {
        { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15 },
        { 14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3 },
        { 11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4 },
        { 7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8 },
        { 9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13 },
        { 2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9 },
        { 12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11 },
        { 13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10 },
        { 6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5 },
        { 10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0 },
        { 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15 },
        { 14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3 }
    };

    private static byte[] Blake2bHash(ReadOnlySpan<byte> input, int outLen)
    {
        Span<ulong> h = stackalloc ulong[8];
        Blake2bIv.AsSpan().CopyTo(h);
        h[0] ^= 0x01010000UL | (uint)outLen;

        Span<byte> block = stackalloc byte[128];
        var total = input.Length;
        var offset = 0;

        while (total - offset > 128)
        {
            input.Slice(offset, 128).CopyTo(block);
            offset += 128;
            Blake2bCompress(h, block, (ulong)offset, isLast: false);
        }

        block.Clear();
        var rem = total - offset;
        if (rem > 0)
        {
            input.Slice(offset, rem).CopyTo(block);
        }
        Blake2bCompress(h, block, (ulong)total, isLast: true);

        var result = new byte[outLen];
        Span<byte> fullOut = stackalloc byte[64];
        for (var i = 0; i < 8; i++)
        {
            BinaryPrimitives.WriteUInt64LittleEndian(fullOut.Slice(i * 8, 8), h[i]);
        }
        fullOut[..outLen].CopyTo(result);
        return result;
    }

    private static void Blake2bCompress(Span<ulong> h, ReadOnlySpan<byte> block128, ulong counter, bool isLast)
    {
        Span<ulong> m = stackalloc ulong[16];
        for (var i = 0; i < 16; i++)
        {
            m[i] = BinaryPrimitives.ReadUInt64LittleEndian(block128.Slice(i * 8, 8));
        }

        Span<ulong> v = stackalloc ulong[16];
        h.CopyTo(v[..8]);
        Blake2bIv.AsSpan().CopyTo(v[8..]);
        v[12] ^= counter;
        if (isLast)
        {
            v[14] = ~v[14];
        }

        for (var r = 0; r < 12; r++)
        {
            Blake2bG(ref v[0], ref v[4], ref v[8], ref v[12], m[Blake2bSigma[r, 0]], m[Blake2bSigma[r, 1]]);
            Blake2bG(ref v[1], ref v[5], ref v[9], ref v[13], m[Blake2bSigma[r, 2]], m[Blake2bSigma[r, 3]]);
            Blake2bG(ref v[2], ref v[6], ref v[10], ref v[14], m[Blake2bSigma[r, 4]], m[Blake2bSigma[r, 5]]);
            Blake2bG(ref v[3], ref v[7], ref v[11], ref v[15], m[Blake2bSigma[r, 6]], m[Blake2bSigma[r, 7]]);
            Blake2bG(ref v[0], ref v[5], ref v[10], ref v[15], m[Blake2bSigma[r, 8]], m[Blake2bSigma[r, 9]]);
            Blake2bG(ref v[1], ref v[6], ref v[11], ref v[12], m[Blake2bSigma[r, 10]], m[Blake2bSigma[r, 11]]);
            Blake2bG(ref v[2], ref v[7], ref v[8], ref v[13], m[Blake2bSigma[r, 12]], m[Blake2bSigma[r, 13]]);
            Blake2bG(ref v[3], ref v[4], ref v[9], ref v[14], m[Blake2bSigma[r, 14]], m[Blake2bSigma[r, 15]]);
        }

        for (var i = 0; i < 8; i++)
        {
            h[i] ^= v[i] ^ v[i + 8];
        }
    }

    private static void Blake2bG(ref ulong a, ref ulong b, ref ulong c, ref ulong d, ulong x, ulong y)
    {
        a = unchecked(a + b + x);
        d = BitOperations.RotateRight(d ^ a, 32);
        c = unchecked(c + d);
        b = BitOperations.RotateRight(b ^ c, 24);
        a = unchecked(a + b + y);
        d = BitOperations.RotateRight(d ^ a, 16);
        c = unchecked(c + d);
        b = BitOperations.RotateRight(b ^ c, 63);
    }
}

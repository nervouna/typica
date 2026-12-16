using System.Collections.Concurrent;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;

namespace Typica.Core.Security;

public static class SecretAccountKeys
{
    public const string BearerToken = "bearer_token";
    public const string EndpointUrl = "sync_endpoint_url";
    public const string VaultPassphrase = "vault_passphrase";
    public const string VaultRecoveryBundle = "vault_recovery_bundle";
    public const string LocalPinUnlockToken = "local_pin_unlock_token";
}

public interface ISecretStore
{
    void SaveSecret(string account, ReadOnlySpan<byte> secret, bool requireUserPresence = false);
    byte[]? ReadSecret(string account);
    bool DeleteSecret(string account);
    bool RequiresUserPresence(string account);
}

public static class SecretStoreExtensions
{
    public static void SaveString(this ISecretStore store, string account, string value, bool requireUserPresence = false)
    {
        ArgumentNullException.ThrowIfNull(store);
        ArgumentNullException.ThrowIfNull(value);
        var bytes = Encoding.UTF8.GetBytes(value);
        try
        {
            store.SaveSecret(account, bytes, requireUserPresence);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(bytes);
        }
    }

    public static string? ReadString(this ISecretStore store, string account)
    {
        ArgumentNullException.ThrowIfNull(store);
        var bytes = store.ReadSecret(account);
        if (bytes is null)
        {
            return null;
        }
        try
        {
            return Encoding.UTF8.GetString(bytes);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(bytes);
        }
    }
}

public sealed class InMemorySecretStore : ISecretStore
{
    private readonly ConcurrentDictionary<string, (byte[] Secret, bool RequireUserPresence)> _entries =
        new(StringComparer.Ordinal);

    public void SaveSecret(string account, ReadOnlySpan<byte> secret, bool requireUserPresence = false)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);
        var copy = secret.ToArray();
        _entries.AddOrUpdate(
            account,
            _ => (copy, requireUserPresence),
            (_, existing) =>
            {
                CryptographicOperations.ZeroMemory(existing.Secret);
                return (copy, requireUserPresence);
            });
    }

    public byte[]? ReadSecret(string account)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);
        return _entries.TryGetValue(account, out var entry) ? entry.Secret.ToArray() : null;
    }

    public bool DeleteSecret(string account)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);
        if (_entries.TryRemove(account, out var existing))
        {
            CryptographicOperations.ZeroMemory(existing.Secret);
            return true;
        }
        return false;
    }

    public bool RequiresUserPresence(string account)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);
        return _entries.TryGetValue(account, out var entry) && entry.RequireUserPresence;
    }
}

public sealed class DpapiSecretStore : ISecretStore
{
    private const uint CryptProtectUiForbidden = 0x01;
    private readonly string _directoryPath;
    private readonly string _scopeKey;
    private readonly object _ioGate = new();

    public DpapiSecretStore(string directoryPath, string? scopeKey = null)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(directoryPath);
        _directoryPath = Path.GetFullPath(directoryPath);
        _scopeKey = scopeKey?.Trim() ?? "default";
    }

    public void SaveSecret(string account, ReadOnlySpan<byte> secret, bool requireUserPresence = false)
    {
        EnsureWindows();
        ArgumentException.ThrowIfNullOrWhiteSpace(account);

        var envelope = new byte[1 + secret.Length];
        envelope[0] = requireUserPresence ? (byte)1 : (byte)0;
        secret.CopyTo(envelope.AsSpan(1));
        var entropy = BuildEntropy(account);

        byte[] protectedBytes;
        try
        {
            protectedBytes = ProtectWindows(envelope, entropy);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(envelope);
            CryptographicOperations.ZeroMemory(entropy);
        }

        lock (_ioGate)
        {
            Directory.CreateDirectory(_directoryPath);
            var targetPath = ResolvePath(account);
            var tempPath = $"{targetPath}.{Guid.NewGuid():N}.tmp";
            File.WriteAllBytes(tempPath, protectedBytes);
            File.Move(tempPath, targetPath, overwrite: true);
        }
    }

    public byte[]? ReadSecret(string account)
    {
        EnsureWindows();
        ArgumentException.ThrowIfNullOrWhiteSpace(account);

        var envelope = ReadEnvelope(account);
        if (envelope is null)
        {
            return null;
        }
        try
        {
            if (envelope.Length < 1)
            {
                return null;
            }
            return envelope.AsSpan(1).ToArray();
        }
        finally
        {
            CryptographicOperations.ZeroMemory(envelope);
        }
    }

    public bool DeleteSecret(string account)
    {
        EnsureWindows();
        ArgumentException.ThrowIfNullOrWhiteSpace(account);
        lock (_ioGate)
        {
            var path = ResolvePath(account);
            if (!File.Exists(path))
            {
                return false;
            }
            File.Delete(path);
            return true;
        }
    }

    public bool RequiresUserPresence(string account)
    {
        EnsureWindows();
        ArgumentException.ThrowIfNullOrWhiteSpace(account);
        var envelope = ReadEnvelope(account);
        if (envelope is null)
        {
            return false;
        }
        try
        {
            return envelope.Length >= 1 && envelope[0] == 1;
        }
        finally
        {
            CryptographicOperations.ZeroMemory(envelope);
        }
    }

    private byte[]? ReadEnvelope(string account)
    {
        byte[] cipherBytes;
        lock (_ioGate)
        {
            var path = ResolvePath(account);
            if (!File.Exists(path))
            {
                return null;
            }
            cipherBytes = File.ReadAllBytes(path);
        }

        var entropy = BuildEntropy(account);
        try
        {
            return UnprotectWindows(cipherBytes, entropy);
        }
        finally
        {
            CryptographicOperations.ZeroMemory(entropy);
        }
    }

    private string ResolvePath(string account)
    {
        var digest = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(account))).ToLowerInvariant();
        return Path.Combine(_directoryPath, $"{digest}.dpapi");
    }

    private byte[] BuildEntropy(string account)
    {
        return SHA256.HashData(Encoding.UTF8.GetBytes($"typica:dpapi:v1:{_scopeKey}:{account}"));
    }

    private static void EnsureWindows()
    {
        if (!OperatingSystem.IsWindows())
        {
            throw new PlatformNotSupportedException("Windows DPAPI secret storage requires Windows.");
        }
    }

    private static byte[] ProtectWindows(byte[] plainBytes, byte[] entropyBytes)
    {
        var plainHandle = GCHandle.Alloc(plainBytes, GCHandleType.Pinned);
        var entropyHandle = GCHandle.Alloc(entropyBytes, GCHandleType.Pinned);
        DATA_BLOB outBlob = default;
        try
        {
            var inBlob = new DATA_BLOB
            {
                cbData = (uint)plainBytes.Length,
                pbData = plainHandle.AddrOfPinnedObject()
            };
            var entropyBlob = new DATA_BLOB
            {
                cbData = (uint)entropyBytes.Length,
                pbData = entropyHandle.AddrOfPinnedObject()
            };

            if (!CryptProtectData(
                ref inBlob,
                "TypicaSecret",
                ref entropyBlob,
                IntPtr.Zero,
                IntPtr.Zero,
                CryptProtectUiForbidden,
                out outBlob))
            {
                var err = Marshal.GetLastWin32Error();
                throw new CryptographicException($"CryptProtectData failed with Win32 error {err}.");
            }

            var output = new byte[outBlob.cbData];
            Marshal.Copy(outBlob.pbData, output, 0, (int)outBlob.cbData);
            return output;
        }
        finally
        {
            if (outBlob.pbData != IntPtr.Zero)
            {
                LocalFree(outBlob.pbData);
            }
            if (entropyHandle.IsAllocated)
            {
                entropyHandle.Free();
            }
            if (plainHandle.IsAllocated)
            {
                plainHandle.Free();
            }
        }
    }

    private static byte[] UnprotectWindows(byte[] cipherBytes, byte[] entropyBytes)
    {
        var cipherHandle = GCHandle.Alloc(cipherBytes, GCHandleType.Pinned);
        var entropyHandle = GCHandle.Alloc(entropyBytes, GCHandleType.Pinned);
        DATA_BLOB outBlob = default;
        try
        {
            var inBlob = new DATA_BLOB
            {
                cbData = (uint)cipherBytes.Length,
                pbData = cipherHandle.AddrOfPinnedObject()
            };
            var entropyBlob = new DATA_BLOB
            {
                cbData = (uint)entropyBytes.Length,
                pbData = entropyHandle.AddrOfPinnedObject()
            };

            if (!CryptUnprotectData(
                ref inBlob,
                IntPtr.Zero,
                ref entropyBlob,
                IntPtr.Zero,
                IntPtr.Zero,
                CryptProtectUiForbidden,
                out outBlob))
            {
                var err = Marshal.GetLastWin32Error();
                throw new CryptographicException($"CryptUnprotectData failed with Win32 error {err}.");
            }

            var output = new byte[outBlob.cbData];
            Marshal.Copy(outBlob.pbData, output, 0, (int)outBlob.cbData);
            return output;
        }
        finally
        {
            if (outBlob.pbData != IntPtr.Zero)
            {
                LocalFree(outBlob.pbData);
            }
            if (entropyHandle.IsAllocated)
            {
                entropyHandle.Free();
            }
            if (cipherHandle.IsAllocated)
            {
                cipherHandle.Free();
            }
        }
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct DATA_BLOB
    {
        public uint cbData;
        public IntPtr pbData;
    }

    [DllImport("crypt32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptProtectData(
        ref DATA_BLOB pDataIn,
        string? szDataDescr,
        ref DATA_BLOB pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        uint dwFlags,
        out DATA_BLOB pDataOut);

    [DllImport("crypt32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptUnprotectData(
        ref DATA_BLOB pDataIn,
        IntPtr ppszDataDescr,
        ref DATA_BLOB pOptionalEntropy,
        IntPtr pvReserved,
        IntPtr pPromptStruct,
        uint dwFlags,
        out DATA_BLOB pDataOut);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr LocalFree(IntPtr hMem);
}

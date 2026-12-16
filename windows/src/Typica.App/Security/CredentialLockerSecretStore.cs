using System.Runtime.InteropServices;
using Typica.Core.Security;
using Windows.Security.Credentials;

namespace Typica.App.Security;

public sealed class CredentialLockerSecretStore : ISecretStore
{
    private const int LockerCharLimit = 2000;
    private readonly string _resourceName;
    private readonly DpapiSecretStore _dpapiFallback;
    private readonly object _gate = new();

    public CredentialLockerSecretStore(string dpapiDirectory, string scopeKey)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(dpapiDirectory);
        ArgumentException.ThrowIfNullOrWhiteSpace(scopeKey);
        _resourceName = $"Typica:{scopeKey.Trim()}";
        _dpapiFallback = new DpapiSecretStore(dpapiDirectory, scopeKey);
    }

    public void SaveSecret(string account, ReadOnlySpan<byte> secret, bool requireUserPresence = false)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);

        lock (_gate)
        {
            var encoded = Convert.ToBase64String(secret);
            if (encoded.Length <= LockerCharLimit)
            {
                RemoveFromLocker(account);
                var vault = new PasswordVault();
                var payload = $"{(requireUserPresence ? "1" : "0")}:{encoded}";
                vault.Add(new PasswordCredential(_resourceName, account, payload));
                _dpapiFallback.DeleteSecret(account);
            }
            else
            {
                RemoveFromLocker(account);
                _dpapiFallback.SaveSecret(account, secret, requireUserPresence);
            }
        }
    }

    public byte[]? ReadSecret(string account)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);

        lock (_gate)
        {
            var lockerPayload = TryReadLockerPayload(account);
            if (lockerPayload is not null)
            {
                var sep = lockerPayload.IndexOf(':');
                var b64 = sep >= 0 ? lockerPayload[(sep + 1)..] : lockerPayload;
                return Convert.FromBase64String(b64);
            }

            return _dpapiFallback.ReadSecret(account);
        }
    }

    public bool DeleteSecret(string account)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);

        lock (_gate)
        {
            var removedLocker = RemoveFromLocker(account);
            var removedDpapi = _dpapiFallback.DeleteSecret(account);
            return removedLocker || removedDpapi;
        }
    }

    public bool RequiresUserPresence(string account)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(account);

        lock (_gate)
        {
            var lockerPayload = TryReadLockerPayload(account);
            if (lockerPayload is not null)
            {
                return lockerPayload.StartsWith("1:", StringComparison.Ordinal);
            }

            return _dpapiFallback.RequiresUserPresence(account);
        }
    }

    private string? TryReadLockerPayload(string account)
    {
        try
        {
            var vault = new PasswordVault();
            var cred = vault.Retrieve(_resourceName, account);
            cred.RetrievePassword();
            return cred.Password;
        }
        catch (COMException)
        {
            return null;
        }
        catch (Exception)
        {
            return null;
        }
    }

    private bool RemoveFromLocker(string account)
    {
        try
        {
            var vault = new PasswordVault();
            var matches = vault.FindAllByResource(_resourceName);
            var removed = false;
            foreach (var cred in matches)
            {
                if (string.Equals(cred.UserName, account, StringComparison.Ordinal))
                {
                    vault.Remove(cred);
                    removed = true;
                }
            }
            return removed;
        }
        catch (COMException)
        {
            return false;
        }
        catch (Exception)
        {
            return false;
        }
    }
}

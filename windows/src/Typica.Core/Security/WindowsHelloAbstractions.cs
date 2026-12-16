namespace Typica.Core.Security;

public enum WindowsHelloAvailability
{
    Available,
    DeviceNotPresent,
    NotConfiguredForUser,
    DisabledByPolicy,
    NotSupported
}

public enum WindowsHelloVerificationStatus
{
    Verified,
    Canceled,
    DeviceNotPresent,
    NotConfiguredForUser,
    DisabledByPolicy,
    RetriesExhausted,
    DeviceBusy,
    UnknownError
}

public interface IWindowsHelloProvider
{
    Task<WindowsHelloAvailability> CheckAvailabilityAsync(CancellationToken cancellationToken = default);
    Task<WindowsHelloVerificationStatus> RequestVerificationAsync(string promptMessage, CancellationToken cancellationToken = default);
}

public sealed class StubWindowsHelloProvider : IWindowsHelloProvider
{
    private readonly WindowsHelloAvailability _availability;
    private readonly Queue<WindowsHelloVerificationStatus> _responses;
    private readonly object _gate = new();

    public StubWindowsHelloProvider(
        WindowsHelloAvailability availability,
        params WindowsHelloVerificationStatus[] statuses)
    {
        _availability = availability;
        _responses = new Queue<WindowsHelloVerificationStatus>(statuses);
    }

    public Task<WindowsHelloAvailability> CheckAvailabilityAsync(CancellationToken cancellationToken = default)
    {
        return Task.FromResult(_availability);
    }

    public Task<WindowsHelloVerificationStatus> RequestVerificationAsync(
        string promptMessage,
        CancellationToken cancellationToken = default)
    {
        if (_availability != WindowsHelloAvailability.Available)
        {
            return Task.FromResult(MapUnavailableStatus(_availability));
        }

        lock (_gate)
        {
            if (_responses.Count > 0)
            {
                return Task.FromResult(_responses.Dequeue());
            }
        }

        return Task.FromResult(WindowsHelloVerificationStatus.Verified);
    }

    private static WindowsHelloVerificationStatus MapUnavailableStatus(WindowsHelloAvailability availability) =>
        availability switch
        {
            WindowsHelloAvailability.DeviceNotPresent => WindowsHelloVerificationStatus.DeviceNotPresent,
            WindowsHelloAvailability.NotConfiguredForUser => WindowsHelloVerificationStatus.NotConfiguredForUser,
            WindowsHelloAvailability.DisabledByPolicy => WindowsHelloVerificationStatus.DisabledByPolicy,
            _ => WindowsHelloVerificationStatus.UnknownError
        };
}

public sealed class VaultBiometricProtector
{
    private readonly ISecretStore _secretStore;
    private readonly IWindowsHelloProvider _helloProvider;

    public VaultBiometricProtector(ISecretStore secretStore, IWindowsHelloProvider helloProvider)
    {
        _secretStore = secretStore ?? throw new ArgumentNullException(nameof(secretStore));
        _helloProvider = helloProvider ?? throw new ArgumentNullException(nameof(helloProvider));
    }

    public async Task SaveProtectedVaultPassphraseAsync(
        string passphrase,
        CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrEmpty(passphrase))
        {
            throw new ArgumentException("Vault passphrase must not be empty.", nameof(passphrase));
        }

        var availability = await _helloProvider.CheckAvailabilityAsync(cancellationToken).ConfigureAwait(false);
        if (availability != WindowsHelloAvailability.Available)
        {
            throw new InvalidOperationException($"Windows Hello is unavailable: {availability}.");
        }

        var verification = await _helloProvider.RequestVerificationAsync(
            "Verify your identity with Windows Hello to protect your Privacy Vault passphrase.",
            cancellationToken).ConfigureAwait(false);
        if (verification != WindowsHelloVerificationStatus.Verified)
        {
            throw new InvalidOperationException($"Windows Hello verification did not succeed: {verification}.");
        }

        _secretStore.SaveString(SecretAccountKeys.VaultPassphrase, passphrase, requireUserPresence: true);
    }

    public async Task<string?> UnlockAndReadVaultPassphraseAsync(CancellationToken cancellationToken = default)
    {
        var saved = _secretStore.ReadString(SecretAccountKeys.VaultPassphrase);
        if (string.IsNullOrEmpty(saved))
        {
            return null;
        }

        var availability = await _helloProvider.CheckAvailabilityAsync(cancellationToken).ConfigureAwait(false);
        if (availability != WindowsHelloAvailability.Available)
        {
            return null;
        }

        var verification = await _helloProvider.RequestVerificationAsync(
            "Unlock Typica Privacy Vault with Windows Hello.",
            cancellationToken).ConfigureAwait(false);
        return verification == WindowsHelloVerificationStatus.Verified ? saved : null;
    }

    public bool HasProtectedVaultPassphrase() =>
        !string.IsNullOrEmpty(_secretStore.ReadString(SecretAccountKeys.VaultPassphrase));

    public bool ClearProtectedVaultPassphrase() =>
        _secretStore.DeleteSecret(SecretAccountKeys.VaultPassphrase);
}

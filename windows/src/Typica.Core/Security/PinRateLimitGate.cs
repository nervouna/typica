using System.Text.Json;
using System.Text.Json.Serialization;

namespace Typica.Core.Security;

public static class PinRateLimitPolicy
{
    public const int MaxUnthrottledAttempts = 5;
    public static readonly int[] CooldownScheduleSeconds = [5, 15, 30, 60, 120, 300];

    public static int ComputeCooldownSeconds(int failedAttempts)
    {
        if (failedAttempts < MaxUnthrottledAttempts)
        {
            return 0;
        }
        var index = Math.Min(failedAttempts - MaxUnthrottledAttempts, CooldownScheduleSeconds.Length - 1);
        return CooldownScheduleSeconds[index];
    }
}

public sealed record PinRateLimitRecord(
    [property: JsonPropertyName("failed_attempts")] int FailedAttempts,
    [property: JsonPropertyName("lockout_until_unix_seconds")] long? LockoutUntilUnixSeconds);

public interface IPinRateLimitStore
{
    PinRateLimitRecord Load();
    void Save(PinRateLimitRecord record);
    void Reset();
}

public sealed class InMemoryPinRateLimitStore : IPinRateLimitStore
{
    private readonly object _gate = new();
    private PinRateLimitRecord _record = new(0, null);

    public PinRateLimitRecord Load()
    {
        lock (_gate)
        {
            return _record;
        }
    }

    public void Save(PinRateLimitRecord record)
    {
        ArgumentNullException.ThrowIfNull(record);
        lock (_gate)
        {
            _record = record;
        }
    }

    public void Reset()
    {
        lock (_gate)
        {
            _record = new(0, null);
        }
    }
}

public sealed class FilePinRateLimitStore : IPinRateLimitStore
{
    private readonly string _filePath;
    private readonly object _ioGate = new();

    public FilePinRateLimitStore(string configDirectory)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(configDirectory);
        _filePath = Path.Combine(Path.GetFullPath(configDirectory), "pin-rate-limit.json");
    }

    public PinRateLimitRecord Load()
    {
        lock (_ioGate)
        {
            if (!File.Exists(_filePath))
            {
                return new PinRateLimitRecord(0, null);
            }

            try
            {
                var json = File.ReadAllText(_filePath);
                var decoded = JsonSerializer.Deserialize<PinRateLimitRecord>(json);
                return decoded is null
                    ? new PinRateLimitRecord(0, null)
                    : new PinRateLimitRecord(Math.Max(0, decoded.FailedAttempts), decoded.LockoutUntilUnixSeconds);
            }
            catch (Exception)
            {
                return new PinRateLimitRecord(0, null);
            }
        }
    }

    public void Save(PinRateLimitRecord record)
    {
        ArgumentNullException.ThrowIfNull(record);
        lock (_ioGate)
        {
            var dir = Path.GetDirectoryName(_filePath)!;
            Directory.CreateDirectory(dir);
            var temp = $"{_filePath}.{Guid.NewGuid():N}.tmp";
            File.WriteAllText(temp, JsonSerializer.Serialize(record));
            File.Move(temp, _filePath, overwrite: true);
        }
    }

    public void Reset()
    {
        Save(new PinRateLimitRecord(0, null));
    }
}

public sealed class PinLockoutException : InvalidOperationException
{
    public PinLockoutException(int remainingSeconds, string message)
        : base(message)
    {
        RemainingSeconds = remainingSeconds;
    }

    public int RemainingSeconds { get; }
}

public sealed class LocalPinGate
{
    private readonly IPinRateLimitStore _store;
    private readonly Func<DateTimeOffset> _utcNow;
    private PinRateLimitRecord _state;

    public LocalPinGate(IPinRateLimitStore? store = null, Func<DateTimeOffset>? utcNow = null)
    {
        _store = store ?? new InMemoryPinRateLimitStore();
        _utcNow = utcNow ?? (() => DateTimeOffset.UtcNow);
        _state = _store.Load();
    }

    public int FailedAttempts
    {
        get
        {
            _state = _store.Load();
            return _state.FailedAttempts;
        }
    }

    public int GetRemainingLockoutSeconds()
    {
        _state = _store.Load();
        if (!_state.LockoutUntilUnixSeconds.HasValue)
        {
            return 0;
        }
        var nowSec = _utcNow().ToUnixTimeSeconds();
        var diff = _state.LockoutUntilUnixSeconds.Value - nowSec;
        return diff > 0 ? (int)Math.Min(diff, int.MaxValue) : 0;
    }

    public bool VerifyPin(string pin, Func<string, bool> verifier)
    {
        ArgumentNullException.ThrowIfNull(verifier);

        var remaining = GetRemainingLockoutSeconds();
        if (remaining > 0)
        {
            throw new PinLockoutException(
                remaining,
                $"Too many failed PIN attempts. Try again in {remaining} seconds.");
        }

        if (!string.IsNullOrEmpty(pin) && verifier(pin))
        {
            Reset();
            return true;
        }

        var nextAttempts = _state.FailedAttempts + 1;
        var cooldown = PinRateLimitPolicy.ComputeCooldownSeconds(nextAttempts);
        long? until = cooldown > 0 ? _utcNow().ToUnixTimeSeconds() + cooldown : null;
        _state = new PinRateLimitRecord(nextAttempts, until);
        _store.Save(_state);
        return false;
    }

    public void Reset()
    {
        _state = new PinRateLimitRecord(0, null);
        _store.Save(_state);
    }
}

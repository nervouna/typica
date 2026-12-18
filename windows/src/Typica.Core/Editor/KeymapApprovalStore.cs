using System.Security.Cryptography;
using System.Text;
using System.Text.Encodings.Web;
using System.Text.Json;

namespace Typica.Core.Editor;

public sealed record KeymapApprovalRecord(
    ulong Revision,
    string PayloadDigest
);

public sealed record PersistedKeymapApprovalState(
    KeymapApprovalRecord? Approved = null,
    KeymapApprovalRecord? Rejected = null,
    string? ApprovedOverridesJson = null,
    bool ActiveOverridesLocallyApproved = false,
    string? PendingLocalSavePayloadDigest = null
);

public interface IKeymapApprovalStore
{
    PersistedKeymapApprovalState Load();
    void Save(PersistedKeymapApprovalState state);
}

public sealed class FileKeymapApprovalStore : IKeymapApprovalStore
{
    private readonly string _filePath;
    private readonly object _ioGate = new();

    public FileKeymapApprovalStore(string configDirectory, string workspaceIdentifier)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(configDirectory);
        ArgumentException.ThrowIfNullOrWhiteSpace(workspaceIdentifier);
        var idDigest = Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(workspaceIdentifier))).ToLowerInvariant();
        _filePath = Path.Combine(Path.GetFullPath(configDirectory), $"keymap-approval-{idDigest}.json");
    }

    public PersistedKeymapApprovalState Load()
    {
        lock (_ioGate)
        {
            if (!File.Exists(_filePath))
            {
                return new PersistedKeymapApprovalState();
            }

            try
            {
                var json = File.ReadAllText(_filePath, Encoding.UTF8);
                return JsonSerializer.Deserialize<PersistedKeymapApprovalState>(json)
                    ?? new PersistedKeymapApprovalState();
            }
            catch (Exception)
            {
                return new PersistedKeymapApprovalState();
            }
        }
    }

    public void Save(PersistedKeymapApprovalState state)
    {
        ArgumentNullException.ThrowIfNull(state);
        lock (_ioGate)
        {
            var dir = Path.GetDirectoryName(_filePath)!;
            Directory.CreateDirectory(dir);
            var temp = $"{_filePath}.{Guid.NewGuid():N}.tmp";
            File.WriteAllText(temp, JsonSerializer.Serialize(state), Encoding.UTF8);
            File.Move(temp, _filePath, overwrite: true);
        }
    }

    public static string ComputeCanonicalPayloadDigest(string rawJson)
    {
        var trimmed = (rawJson ?? string.Empty).Trim();
        byte[] canonicalBytes;
        try
        {
            using var doc = JsonDocument.Parse(trimmed);
            using var ms = new MemoryStream();
            using (var writer = new Utf8JsonWriter(ms, new JsonWriterOptions
            {
                Indented = false,
                Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping
            }))
            {
                WriteCanonicalJson(writer, doc.RootElement);
            }
            canonicalBytes = ms.ToArray();
        }
        catch (JsonException)
        {
            canonicalBytes = Encoding.UTF8.GetBytes(trimmed);
        }

        return Convert.ToHexString(SHA256.HashData(canonicalBytes)).ToLowerInvariant();
    }

    private static void WriteCanonicalJson(Utf8JsonWriter writer, JsonElement element)
    {
        switch (element.ValueKind)
        {
            case JsonValueKind.Object:
                writer.WriteStartObject();
                foreach (var prop in element.EnumerateObject().OrderBy(p => p.Name, StringComparer.Ordinal))
                {
                    writer.WritePropertyName(prop.Name);
                    WriteCanonicalJson(writer, prop.Value);
                }
                writer.WriteEndObject();
                break;
            case JsonValueKind.Array:
                writer.WriteStartArray();
                foreach (var item in element.EnumerateArray())
                {
                    WriteCanonicalJson(writer, item);
                }
                writer.WriteEndArray();
                break;
            case JsonValueKind.String:
                writer.WriteStringValue(element.GetString());
                break;
            case JsonValueKind.Number:
                writer.WriteRawValue(element.GetRawText(), skipInputValidation: true);
                break;
            case JsonValueKind.True:
                writer.WriteBooleanValue(true);
                break;
            case JsonValueKind.False:
                writer.WriteBooleanValue(false);
                break;
            case JsonValueKind.Null:
                writer.WriteNullValue();
                break;
        }
    }
}

using System.ComponentModel;
using System.Runtime.CompilerServices;
using System.Text.Json;
using Typica.Core.Ffi;

namespace Typica.Core.Theme;

public sealed class ThemeStudioService : INotifyPropertyChanged
{
    private readonly TypicaWorkspaceBridge _bridge;
    private readonly WorkspaceStore? _store;
    private readonly ThemeConfigSyncClient _syncClient;
    private readonly List<FfiResolvedTheme> _customThemes = new();

    private FfiResolvedTheme _activeTheme;
    private FfiResolvedTheme _previewTheme;
    private CustomThemeDraft _draft;
    private string _rawThemeJson = string.Empty;
    private string? _validationError;
    private string? _statusMessage;
    private bool _isLivePreviewEnabled = true;

    public ThemeStudioService(
        TypicaWorkspaceBridge bridge,
        WorkspaceStore? store = null,
        ThemeConfigSyncClient? syncClient = null)
    {
        _bridge = bridge ?? throw new ArgumentNullException(nameof(bridge));
        _store = store;
        _syncClient = syncClient ?? new ThemeConfigSyncClient();
        BuiltinPresets = TypicaWorkspaceBridge.BuiltinThemePresets();

        var initial = ResolveConfiguredActiveThemeInternal();
        _activeTheme = initial;
        _previewTheme = initial;
        _draft = CustomThemeDraft.FromResolved(initial);
        _rawThemeJson = SafeSerialize(_draft);
        ReloadCustomThemes();
    }

    public event PropertyChangedEventHandler? PropertyChanged;

    public event EventHandler<FfiResolvedTheme>? ActiveThemeChanged;

    public IReadOnlyList<FfiResolvedTheme> BuiltinPresets { get; }

    public IReadOnlyList<FfiResolvedTheme> CustomThemes => _customThemes;

    public FfiResolvedTheme ActiveTheme
    {
        get => _activeTheme;
        private set
        {
            if (!ReferenceEquals(_activeTheme, value))
            {
                _activeTheme = value;
                OnPropertyChanged();
                ActiveThemeChanged?.Invoke(this, value);
            }
        }
    }

    public FfiResolvedTheme PreviewTheme
    {
        get => _previewTheme;
        private set => SetField(ref _previewTheme, value);
    }

    public CustomThemeDraft Draft
    {
        get => _draft;
        private set => SetField(ref _draft, value);
    }

    public string RawThemeJson
    {
        get => _rawThemeJson;
        private set => SetField(ref _rawThemeJson, value);
    }

    public string? ValidationError
    {
        get => _validationError;
        private set => SetField(ref _validationError, value);
    }

    public string? StatusMessage
    {
        get => _statusMessage;
        private set => SetField(ref _statusMessage, value);
    }

    public bool IsLivePreviewEnabled
    {
        get => _isLivePreviewEnabled;
        set => SetField(ref _isLivePreviewEnabled, value);
    }

    public static IReadOnlyList<string> RecommendedProseFonts { get; } =
    [
        "New York, Charter, Georgia, serif",
        "Georgia, Cambria, serif",
        "Segoe UI Variable Text, Inter, sans-serif",
        "Noto Serif SC, Georgia, serif"
    ];

    public static IReadOnlyList<string> RecommendedUiFonts { get; } =
    [
        "Segoe UI Variable Text, Segoe UI, Inter, sans-serif",
        "-apple-system, BlinkMacSystemFont, Inter, sans-serif",
        "Inter, Segoe UI, sans-serif"
    ];

    public static IReadOnlyList<string> RecommendedMonoFonts { get; } =
    [
        "Cascadia Mono, JetBrains Mono, Consolas, monospace",
        "JetBrains Mono, SF Mono, Menlo, monospace",
        "Consolas, Courier New, monospace"
    ];

    public static IReadOnlyList<string> RecommendedCjkFonts { get; } =
    [
        "Microsoft YaHei UI, PingFang SC, Noto Sans CJK SC, sans-serif",
        "PingFang SC, Hiragino Sans, Noto Sans CJK SC, sans-serif",
        "Yu Gothic UI, Meiryo, sans-serif",
        "Noto Sans CJK SC, Microsoft YaHei UI, sans-serif"
    ];

    public FfiResolvedTheme LoadConfiguredActiveTheme()
    {
        ReloadCustomThemes();
        var resolved = ResolveConfiguredActiveThemeInternal();
        ActiveTheme = resolved;
        PreviewTheme = resolved;
        Draft = CustomThemeDraft.FromResolved(resolved);
        RawThemeJson = SafeSerialize(Draft);
        ValidationError = null;
        return resolved;
    }

    public void ReloadCustomThemes()
    {
        _customThemes.Clear();
        foreach (var id in ListCustomThemeIds())
        {
            var raw = _bridge.GetConfig(ThemeSchemaCatalog.CustomThemeConfigKey(id));
            if (string.IsNullOrWhiteSpace(raw))
            {
                continue;
            }
            try
            {
                var resolved = TypicaWorkspaceBridge.ResolveCustomThemeJson(raw);
                _customThemes.Add(resolved);
            }
            catch
            {
            }
        }
        OnPropertyChanged(nameof(CustomThemes));
    }

    public FfiResolvedTheme SelectPreset(string id)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(id);
        var trimmedId = id.Trim();
        FfiResolvedTheme resolved;
        if (ThemeSchemaCatalog.BuiltinPresetIds.Contains(trimmedId))
        {
            resolved = TypicaWorkspaceBridge.ResolveTheme(trimmedId);
        }
        else
        {
            var customRaw = _bridge.GetConfig(ThemeSchemaCatalog.CustomThemeConfigKey(trimmedId));
            resolved = !string.IsNullOrWhiteSpace(customRaw)
                ? TypicaWorkspaceBridge.ResolveCustomThemeJson(customRaw)
                : TypicaWorkspaceBridge.ResolveTheme(trimmedId);
        }

        var encodedId = JsonSerializer.Serialize(resolved.Id);
        _bridge.SetConfig(ThemeSchemaCatalog.ActiveThemeConfigKey, encodedId);
        ActiveTheme = resolved;
        PreviewTheme = resolved;
        Draft = CustomThemeDraft.FromResolved(resolved);
        RawThemeJson = SafeSerialize(Draft);
        ValidationError = null;
        StatusMessage = $"Activated theme {resolved.Name}";
        return resolved;
    }

    public void UpdateDraft(Action<CustomThemeDraft> updateAction)
    {
        ArgumentNullException.ThrowIfNull(updateAction);
        var next = _draft.Clone();
        updateAction(next);
        Draft = next;
        RefreshLivePreview();
    }

    public void ResetDraftFromActive()
    {
        var active = ActiveTheme;
        Draft = CustomThemeDraft.FromResolved(active);
        PreviewTheme = active;
        RawThemeJson = SafeSerialize(Draft);
        ValidationError = null;
        StatusMessage = $"Reset draft from {active.Name}";
    }

    public FfiResolvedTheme ImportCustomThemeJson(string json)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(json);
        RawThemeJson = json;
        var resolved = TypicaWorkspaceBridge.ResolveCustomThemeJson(json);
        Draft = CustomThemeDraft.FromResolved(
            resolved,
            customId: resolved.Id,
            customName: resolved.Name,
            basePreset: null);
        PreviewTheme = resolved;
        ValidationError = null;
        if (_isLivePreviewEnabled)
        {
            ActiveTheme = resolved;
        }
        StatusMessage = $"Loaded custom theme JSON for {resolved.Id}";
        return resolved;
    }

    public void RefreshLivePreview()
    {
        try
        {
            var json = _draft.ToThemeInputJson();
            RawThemeJson = json;
            var resolved = TypicaWorkspaceBridge.ResolveCustomThemeJson(json);
            PreviewTheme = resolved;
            ValidationError = null;
            if (_isLivePreviewEnabled)
            {
                ActiveTheme = resolved;
            }
        }
        catch (Exception ex)
        {
            ValidationError = ex.Message;
        }
    }

    public FfiResolvedTheme SaveAndApplyCustomTheme(bool activate = true)
    {
        var candidateId = _draft.Id?.Trim() ?? string.Empty;
        if (ThemeSchemaCatalog.BuiltinPresetIds.Contains(candidateId))
        {
            _draft.Id = $"{candidateId}-custom";
        }
        var json = _draft.ToThemeInputJson();
        RawThemeJson = json;
        var resolved = TypicaWorkspaceBridge.ResolveCustomThemeJson(json);
        var canonicalId = resolved.Id;

        _bridge.SetConfig(ThemeSchemaCatalog.CustomThemeConfigKey(canonicalId), json);

        var ids = ListCustomThemeIds().ToList();
        if (!ids.Contains(canonicalId, StringComparer.Ordinal))
        {
            ids.Add(canonicalId);
            _bridge.SetConfig(ThemeSchemaCatalog.CustomThemeIndexConfigKey, JsonSerializer.Serialize(ids));
        }

        if (activate)
        {
            _bridge.SetConfig(ThemeSchemaCatalog.ActiveThemeConfigKey, JsonSerializer.Serialize(canonicalId));
            ActiveTheme = resolved;
        }

        PreviewTheme = resolved;
        ValidationError = null;
        ReloadCustomThemes();
        StatusMessage = $"Saved theme {resolved.Name} ({resolved.Id})";
        _store?.RefreshFromStorage();
        return resolved;
    }

    public async Task SyncThemeConfigToServerAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var activeId = _activeTheme.Id;
        if (!ThemeSchemaCatalog.BuiltinPresetIds.Contains(activeId))
        {
            var customJson = _bridge.GetConfig(ThemeSchemaCatalog.CustomThemeConfigKey(activeId)) ?? RawThemeJson;
            using var customDoc = JsonDocument.Parse(customJson);
            await _syncClient.PutConfigAsync(
                endpointUrl,
                bearerToken,
                ThemeSchemaCatalog.CustomThemeConfigKey(activeId),
                customDoc.RootElement.Clone(),
                cancellationToken: cancellationToken).ConfigureAwait(false);

            var indexIds = ListCustomThemeIds();
            await _syncClient.PutConfigAsync(
                endpointUrl,
                bearerToken,
                ThemeSchemaCatalog.CustomThemeIndexConfigKey,
                indexIds,
                cancellationToken: cancellationToken).ConfigureAwait(false);
        }

        await _syncClient.PutConfigAsync(
            endpointUrl,
            bearerToken,
            ThemeSchemaCatalog.ActiveThemeConfigKey,
            activeId,
            cancellationToken: cancellationToken).ConfigureAwait(false);

        StatusMessage = $"Synced theme '{activeId}' via /v1/config";
    }

    public async Task<FfiResolvedTheme?> PullRemoteThemeConfigAsync(
        string endpointUrl,
        string bearerToken,
        CancellationToken cancellationToken = default)
    {
        var remoteIndex = await _syncClient.GetConfigAsync(
            endpointUrl,
            bearerToken,
            ThemeSchemaCatalog.CustomThemeIndexConfigKey,
            cancellationToken).ConfigureAwait(false);
        if (remoteIndex is not null && remoteIndex.Value.ValueKind == JsonValueKind.Array)
        {
            var ids = remoteIndex.Value.EnumerateArray()
                .Where(e => e.ValueKind == JsonValueKind.String)
                .Select(e => e.GetString()!)
                .Where(ThemeSchemaCatalog.IsValidThemeId)
                .Distinct(StringComparer.Ordinal)
                .ToList();
            foreach (var id in ids)
            {
                var customEntry = await _syncClient.GetConfigAsync(
                    endpointUrl,
                    bearerToken,
                    ThemeSchemaCatalog.CustomThemeConfigKey(id),
                    cancellationToken).ConfigureAwait(false);
                if (customEntry is not null)
                {
                    var raw = customEntry.Value.GetRawText();
                    _ = TypicaWorkspaceBridge.ResolveCustomThemeJson(raw);
                    _bridge.SetConfig(ThemeSchemaCatalog.CustomThemeConfigKey(id), raw);
                }
            }
            _bridge.SetConfig(ThemeSchemaCatalog.CustomThemeIndexConfigKey, JsonSerializer.Serialize(ids));
        }

        var remoteActive = await _syncClient.GetConfigAsync(
            endpointUrl,
            bearerToken,
            ThemeSchemaCatalog.ActiveThemeConfigKey,
            cancellationToken).ConfigureAwait(false);
        if (remoteActive is not null && remoteActive.Value.ValueKind == JsonValueKind.String)
        {
            var activeId = remoteActive.Value.GetString();
            if (!string.IsNullOrWhiteSpace(activeId))
            {
                if (!ThemeSchemaCatalog.BuiltinPresetIds.Contains(activeId)
                    && string.IsNullOrWhiteSpace(_bridge.GetConfig(ThemeSchemaCatalog.CustomThemeConfigKey(activeId))))
                {
                    var customEntry = await _syncClient.GetConfigAsync(
                        endpointUrl,
                        bearerToken,
                        ThemeSchemaCatalog.CustomThemeConfigKey(activeId),
                        cancellationToken).ConfigureAwait(false);
                    if (customEntry is not null)
                    {
                        var raw = customEntry.Value.GetRawText();
                        _ = TypicaWorkspaceBridge.ResolveCustomThemeJson(raw);
                        _bridge.SetConfig(ThemeSchemaCatalog.CustomThemeConfigKey(activeId), raw);
                    }
                }
                ReloadCustomThemes();
                return SelectPreset(activeId);
            }
        }

        ReloadCustomThemes();
        return null;
    }

    public IReadOnlyList<string> ListCustomThemeIds()
    {
        var raw = _bridge.GetConfig(ThemeSchemaCatalog.CustomThemeIndexConfigKey);
        if (string.IsNullOrWhiteSpace(raw))
        {
            return [];
        }
        try
        {
            return JsonSerializer.Deserialize<List<string>>(raw) ?? [];
        }
        catch (JsonException)
        {
            return [];
        }
    }

    private FfiResolvedTheme ResolveConfiguredActiveThemeInternal()
    {
        var fallback = BuiltinPresets.FirstOrDefault() ?? TypicaWorkspaceBridge.ResolveTheme("light");
        var rawActive = _bridge.GetConfig(ThemeSchemaCatalog.ActiveThemeConfigKey);
        if (string.IsNullOrWhiteSpace(rawActive))
        {
            return fallback;
        }
        string? activeId;
        try
        {
            activeId = JsonSerializer.Deserialize<string>(rawActive);
        }
        catch (JsonException)
        {
            return fallback;
        }
        if (string.IsNullOrWhiteSpace(activeId))
        {
            return fallback;
        }
        if (ThemeSchemaCatalog.BuiltinPresetIds.Contains(activeId))
        {
            try
            {
                return TypicaWorkspaceBridge.ResolveTheme(activeId);
            }
            catch
            {
                return fallback;
            }
        }
        var customRaw = _bridge.GetConfig(ThemeSchemaCatalog.CustomThemeConfigKey(activeId));
        if (!string.IsNullOrWhiteSpace(customRaw))
        {
            try
            {
                return TypicaWorkspaceBridge.ResolveCustomThemeJson(customRaw);
            }
            catch
            {
                return fallback;
            }
        }
        return fallback;
    }

    private static string SafeSerialize(CustomThemeDraft draft)
    {
        try
        {
            return draft.ToThemeInputJson();
        }
        catch
        {
            return "{}";
        }
    }

    private bool SetField<T>(ref T field, T value, [CallerMemberName] string? propertyName = null)
    {
        if (EqualityComparer<T>.Default.Equals(field, value))
        {
            return false;
        }
        field = value;
        OnPropertyChanged(propertyName);
        return true;
    }

    private void OnPropertyChanged([CallerMemberName] string? propertyName = null)
    {
        PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(propertyName));
    }
}

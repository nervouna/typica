using System.Net;
using System.Text;
using System.Text.Json;
using Typica.Core;
using Typica.Core.Ffi;
using Typica.Core.Security;
using Typica.Core.Theme;
using Xunit;

namespace Typica.Core.Tests.Theme;

public sealed class ThemeSchemaParityTests : IDisposable
{
    private readonly string _tempRoot;
    private readonly TypicaWorkspaceBridge _bridge;

    public ThemeSchemaParityTests()
    {
        _tempRoot = Path.Combine(Path.GetTempPath(), $"typica-theme-{Guid.NewGuid():N}");
        _bridge = TypicaWorkspaceBridge.OpenInMemory(Path.Combine(_tempRoot, "blobs"));
    }

    public void Dispose()
    {
        _bridge.Dispose();
        if (Directory.Exists(_tempRoot))
        {
            Directory.Delete(_tempRoot, recursive: true);
        }
    }

    [Fact]
    public void BuiltinPresetsAndSchemaTokensMatchThemeSchemaJson()
    {
        var schemaPath = FindRepoRelativePath("specs", "theme-schema.json");
        using var doc = JsonDocument.Parse(File.ReadAllText(schemaPath));
        var defs = doc.RootElement.GetProperty("$defs");

        var expectedPresets = defs
            .GetProperty("builtinPresetId")
            .GetProperty("enum")
            .EnumerateArray()
            .Select(e => e.GetString()!)
            .ToHashSet(StringComparer.Ordinal);
        Assert.Equal(expectedPresets, ThemeSchemaCatalog.BuiltinPresetIds);

        var ffiPresets = TypicaWorkspaceBridge.BuiltinThemePresets();
        Assert.Equal(expectedPresets, ffiPresets.Select(p => p.Id).ToHashSet(StringComparer.Ordinal));

        var expectedAppearances = defs
            .GetProperty("appearance")
            .GetProperty("enum")
            .EnumerateArray()
            .Select(e => e.GetString()!)
            .ToHashSet(StringComparer.Ordinal);
        Assert.Equal(expectedAppearances, ThemeSchemaCatalog.Appearances);

        var expectedSemantic = defs
            .GetProperty("semanticColors")
            .GetProperty("required")
            .EnumerateArray()
            .Select(e => e.GetString()!)
            .ToHashSet(StringComparer.Ordinal);
        Assert.Equal(expectedSemantic, ThemeSchemaCatalog.SemanticTokenNames);

        var expectedSyntax = defs
            .GetProperty("syntaxColors")
            .GetProperty("required")
            .EnumerateArray()
            .Select(e => e.GetString()!)
            .ToHashSet(StringComparer.Ordinal);
        Assert.Equal(expectedSyntax, ThemeSchemaCatalog.SyntaxTokenNames);

        var typoDef = defs.GetProperty("typographyTokens");
        var expectedTypography = typoDef
            .GetProperty("required")
            .EnumerateArray()
            .Select(e => e.GetString()!)
            .ToHashSet(StringComparer.Ordinal);
        Assert.Equal(expectedTypography, ThemeSchemaCatalog.TypographyTokenNames);

        var typoProps = typoDef.GetProperty("properties");
        Assert.Equal(
            typoProps.GetProperty("fontSize").GetProperty("minimum").GetDouble(),
            ThemeSchemaCatalog.MinFontSize);
        Assert.Equal(
            typoProps.GetProperty("fontSize").GetProperty("maximum").GetDouble(),
            ThemeSchemaCatalog.MaxFontSize);
        Assert.Equal(
            typoProps.GetProperty("lineHeightMultiple").GetProperty("minimum").GetDouble(),
            ThemeSchemaCatalog.MinLineHeightMultiple);
        Assert.Equal(
            typoProps.GetProperty("lineHeightMultiple").GetProperty("maximum").GetDouble(),
            ThemeSchemaCatalog.MaxLineHeightMultiple);
        Assert.Equal(
            typoProps.GetProperty("paragraphSpacing").GetProperty("minimum").GetDouble(),
            ThemeSchemaCatalog.MinParagraphSpacing);
        Assert.Equal(
            typoProps.GetProperty("paragraphSpacing").GetProperty("maximum").GetDouble(),
            ThemeSchemaCatalog.MaxParagraphSpacing);
        Assert.Equal(
            typoProps.GetProperty("letterSpacing").GetProperty("minimum").GetDouble(),
            ThemeSchemaCatalog.MinLetterSpacing);
        Assert.Equal(
            typoProps.GetProperty("letterSpacing").GetProperty("maximum").GetDouble(),
            ThemeSchemaCatalog.MaxLetterSpacing);
        Assert.Equal(
            typoProps.GetProperty("maxLineWidthChars").GetProperty("minimum").GetUInt32(),
            ThemeSchemaCatalog.MinMaxLineWidthChars);
        Assert.Equal(
            typoProps.GetProperty("maxLineWidthChars").GetUInt32OrDefault("maximum"),
            ThemeSchemaCatalog.MaxMaxLineWidthChars);

        foreach (var preset in ffiPresets)
        {
            var draft = CustomThemeDraft.FromResolved(preset, customId: $"{preset.Id}-parity", customName: $"{preset.Name} Parity");
            var json = draft.ToThemeInputJson();
            using var serializedDoc = JsonDocument.Parse(json);
            var root = serializedDoc.RootElement;
            Assert.Equal(
                expectedSemantic,
                root.GetProperty("colors").GetProperty("semantic").EnumerateObject().Select(p => p.Name).ToHashSet(StringComparer.Ordinal));
            Assert.Equal(
                expectedSyntax,
                root.GetProperty("colors").GetProperty("syntax").EnumerateObject().Select(p => p.Name).ToHashSet(StringComparer.Ordinal));
            Assert.Equal(
                expectedTypography,
                root.GetProperty("typography").EnumerateObject().Select(p => p.Name).ToHashSet(StringComparer.Ordinal));

            var resolved = draft.ResolveViaFfi();
            Assert.Equal(preset.Appearance, resolved.Appearance);
            Assert.Equal(preset.Tokens.BgPrimary, resolved.Tokens.BgPrimary);
        }
    }

    [Fact]
    public void HexColorParserSupportsRgbRrggbbAndRrggbbaa()
    {
        Assert.True(HexColorParser.TryParse("#ABC", out var shortRgb));
        Assert.Equal((byte)0xAA, shortRgb.R);
        Assert.Equal((byte)0xBB, shortRgb.G);
        Assert.Equal((byte)0xCC, shortRgb.B);
        Assert.Equal((byte)0xFF, shortRgb.A);

        Assert.True(HexColorParser.TryParse("#2563EB", out var rrggbb));
        Assert.Equal((byte)0x25, rrggbb.R);
        Assert.Equal((byte)0x63, rrggbb.G);
        Assert.Equal((byte)0xEB, rrggbb.B);
        Assert.Equal((byte)0xFF, rrggbb.A);

        Assert.True(HexColorParser.TryParse("#11223380", out var rrggbbaa));
        Assert.Equal((byte)0x11, rrggbbaa.R);
        Assert.Equal((byte)0x22, rrggbbaa.G);
        Assert.Equal((byte)0x33, rrggbbaa.B);
        Assert.Equal((byte)0x80, rrggbbaa.A);

        Assert.False(HexColorParser.TryParse("2563EB", out _));
        Assert.False(HexColorParser.TryParse("#12345", out _));
        Assert.False(HexColorParser.TryParse("#ZZZZZZ", out _));
    }

    [Fact]
    public void ThemeStudioResolvesCustomOverridesPersistsConfigAndNotifiesLiveChanges()
    {
        var store = new WorkspaceStore(_bridge);
        store.BootstrapColdStart();

        var studio = new ThemeStudioService(_bridge, store);
        var observedThemes = new List<FfiResolvedTheme>();
        studio.ActiveThemeChanged += (_, theme) => observedThemes.Add(theme);

        studio.SelectPreset("dark");
        Assert.Equal("dark", studio.ActiveTheme.Id);
        Assert.Equal(FfiThemeAppearance.Dark, studio.ActiveTheme.Appearance);
        Assert.Equal("\"dark\"", _bridge.GetConfig(ThemeSchemaCatalog.ActiveThemeConfigKey));

        studio.UpdateDraft(draft =>
        {
            draft.Id = "studio-sepia";
            draft.Name = "Studio Sepia";
            draft.Appearance = FfiThemeAppearance.Light;
            draft.Base = "light";
            draft.Semantic.BgPrimary = "#FBF7EE";
            draft.Semantic.Accent = "#9A3412";
            draft.Syntax.Heading = "#7C2D12";
            draft.Typography.ProseFont = "Georgia, Noto Serif SC, serif";
            draft.Typography.UiFont = "Segoe UI Variable Text, Inter, sans-serif";
            draft.Typography.MonoFont = "Cascadia Mono, JetBrains Mono, monospace";
            draft.Typography.CjkFallbackFont = "Microsoft YaHei UI, Noto Sans CJK SC, sans-serif";
            draft.Typography.FontSize = 18.5;
            draft.Typography.LineHeightMultiple = 1.75;
            draft.Typography.ParagraphSpacing = 14.0;
            draft.Typography.LetterSpacing = 0.25;
            draft.Typography.MaxLineWidthChars = 68;
            draft.Typography.CjkLatinAutoSpacing = false;
        });

        Assert.Null(studio.ValidationError);
        Assert.Equal("#FBF7EE", studio.PreviewTheme.Tokens.BgPrimary);
        Assert.Equal(18.5, studio.PreviewTheme.Typography.FontSize);
        Assert.False(studio.PreviewTheme.Typography.CjkLatinAutoSpacing);

        var saved = studio.SaveAndApplyCustomTheme();
        Assert.Equal("studio-sepia", saved.Id);
        Assert.Equal("Studio Sepia", saved.Name);
        Assert.Equal(68u, saved.Typography.MaxLineWidthChars);
        Assert.Equal("Georgia, Noto Serif SC, serif", saved.Typography.ProseFont);
        Assert.Equal("Cascadia Mono, JetBrains Mono, monospace", saved.Typography.MonoFont);
        Assert.Contains(observedThemes, t => t.Id == "studio-sepia");
        Assert.Equal("\"studio-sepia\"", _bridge.GetConfig(ThemeSchemaCatalog.ActiveThemeConfigKey));
        Assert.NotNull(_bridge.GetConfig(ThemeSchemaCatalog.CustomThemeConfigKey("studio-sepia")));
        Assert.True(_bridge.OutboxPendingCount() >= 3);

        var reloadedStudio = new ThemeStudioService(_bridge);
        reloadedStudio.LoadConfiguredActiveTheme();
        Assert.Equal("studio-sepia", reloadedStudio.ActiveTheme.Id);
        Assert.Contains(reloadedStudio.CustomThemes, t => t.Id == "studio-sepia");

        studio.UpdateDraft(d => d.Id = "light");
        var renamed = studio.SaveAndApplyCustomTheme();
        Assert.Equal("light-custom", renamed.Id);
    }

    [Fact]
    public void ResetDraftFromActiveRestoresDraftPreviewJsonAndClearsValidationError()
    {
        var studio = new ThemeStudioService(_bridge);
        studio.SelectPreset("dark");

        studio.UpdateDraft(draft =>
        {
            draft.Name = "Invalid Draft";
            draft.Semantic.BgPrimary = "not-a-hex-color";
        });
        Assert.NotNull(studio.ValidationError);

        studio.ResetDraftFromActive();

        Assert.Null(studio.ValidationError);
        Assert.Equal("dark", studio.PreviewTheme.Id);
        Assert.Equal("dark-custom", studio.Draft.Id);
        Assert.Equal("dark", studio.Draft.Base);
        Assert.Equal(studio.ActiveTheme.Tokens.BgPrimary, studio.Draft.Semantic.BgPrimary);
        Assert.NotEmpty(studio.RawThemeJson);
        Assert.NotNull(studio.StatusMessage);
        Assert.Contains(studio.ActiveTheme.Name, studio.StatusMessage, StringComparison.Ordinal);
    }

    [Fact]
    public async Task ThemeConfigSyncClientPutsAndGetsOverValidatedEndpoint()
    {
        var requests = new List<(string Method, string Url, string? Auth, string Body)>();
        var serverStore = new Dictionary<string, (JsonElement Value, ulong Revision)>(StringComparer.Ordinal);
        var transport = new DelegateHttpTransport(async req =>
        {
            var body = req.Content is null ? string.Empty : await req.Content.ReadAsStringAsync();
            requests.Add((
                req.Method.Method,
                req.RequestUri!.ToString(),
                req.Headers.Authorization?.ToString(),
                body));

            var key = Uri.UnescapeDataString(req.RequestUri!.AbsolutePath.Replace("/v1/config/", string.Empty, StringComparison.Ordinal));
            if (req.Method == HttpMethod.Put)
            {
                using var payload = JsonDocument.Parse(body);
                var val = payload.RootElement.GetProperty("value").Clone();
                ulong? baseRev = payload.RootElement.TryGetProperty("base_revision", out var br) && br.ValueKind == JsonValueKind.Number
                    ? br.GetUInt64()
                    : null;

                if (serverStore.TryGetValue(key, out var existing))
                {
                    if (baseRev.HasValue && existing.Revision != baseRev.Value)
                    {
                        return (HttpStatusCode.Conflict, JsonSerializer.Serialize(new
                        {
                            error = "Config revision conflict",
                            current_revision = existing.Revision,
                            base_revision = baseRev.Value
                        }));
                    }
                    var nextRev = existing.Revision + 1;
                    serverStore[key] = (val, nextRev);
                    return (HttpStatusCode.OK, JsonSerializer.Serialize(new { key, value = val, revision = nextRev, updated_at = 1700000001000L }));
                }

                serverStore[key] = (val, 1);
                return (HttpStatusCode.OK, JsonSerializer.Serialize(new { key, value = val, revision = 1UL, updated_at = 1700000000000L }));
            }

            if (req.Method == HttpMethod.Get)
            {
                if (!serverStore.TryGetValue(key, out var found))
                {
                    return (HttpStatusCode.NotFound, "{\"error\":\"Config entry not found\"}");
                }
                return (HttpStatusCode.OK, JsonSerializer.Serialize(new { key, value = found.Value, revision = found.Revision, updated_at = 1700000001000L }));
            }

            return (HttpStatusCode.MethodNotAllowed, "{}");
        });

        var syncClient = new ThemeConfigSyncClient(transport);
        await Assert.ThrowsAsync<EndpointValidationException>(() =>
            syncClient.PutConfigAsync("http://remote.example.com", "tok", "theme.active", "dark"));

        var putRes = await syncClient.PutConfigAsync("https://notes.example.com/", "pat-secret", "theme.active", "dark");
        Assert.Equal("theme.active", putRes.Key);
        Assert.Equal(1UL, putRes.Revision);
        Assert.Equal("dark", putRes.Value.GetString());
        Assert.Equal("Bearer pat-secret", requests[0].Auth);

        await Assert.ThrowsAsync<ConfigConflictException>(() =>
            syncClient.PutConfigAsync("https://notes.example.com", "pat-secret", "theme.active", "light", baseRevision: 99));

        var fetched = await syncClient.GetConfigAsync("https://notes.example.com", "pat-secret", "theme.active");
        Assert.NotNull(fetched);
        Assert.Equal("dark", fetched.Value.GetString());
    }

    private static string FindRepoRelativePath(params string[] segments)
    {
        var dir = new DirectoryInfo(AppContext.BaseDirectory);
        while (dir is not null)
        {
            var candidate = Path.Combine(new[] { dir.FullName }.Concat(segments).ToArray());
            if (File.Exists(candidate))
            {
                return candidate;
            }
            dir = dir.Parent;
        }
        throw new FileNotFoundException($"Unable to locate {Path.Combine(segments)} from {AppContext.BaseDirectory}");
    }

    private sealed class DelegateHttpTransport(
        Func<HttpRequestMessage, Task<(HttpStatusCode Status, string Body)>> handler) : IAuthHttpTransport
    {
        public async Task<(HttpStatusCode StatusCode, string Body, IReadOnlyDictionary<string, string> Headers)> SendAsync(
            HttpRequestMessage request,
            CancellationToken cancellationToken = default)
        {
            var (status, body) = await handler(request);
            return (status, body, new Dictionary<string, string>());
        }
    }
}

internal static class JsonTestExtensions
{
    public static uint GetUInt32OrDefault(this JsonElement element, string propertyName) =>
        element.GetProperty(propertyName).GetUInt32();
}

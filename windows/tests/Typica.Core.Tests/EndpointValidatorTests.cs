using Typica.Core;
using Xunit;

namespace Typica.Core.Tests;

public sealed class EndpointValidatorTests
{
    [Theory]
    [InlineData("https://sync.typica.app", "https://sync.typica.app")]
    [InlineData("https://sync.typica.app/", "https://sync.typica.app")]
    [InlineData("https://api.typica.app:8443/custom/", "https://api.typica.app:8443/custom")]
    [InlineData("http://localhost:8787/", "http://localhost:8787")]
    [InlineData("http://127.0.0.1:8787", "http://127.0.0.1:8787")]
    [InlineData("http://[::1]:8787/", "http://[::1]:8787")]
    public void AllowsHttpsAndLoopbackHttpAndStripsTrailingSlash(string raw, string expected)
    {
        var normalized = EndpointValidator.NormalizeOrThrow(raw);
        Assert.Equal(expected, normalized);
    }

    [Theory]
    [InlineData("")]
    [InlineData("   ")]
    [InlineData("not-a-url")]
    [InlineData("http://sync.typica.app")]
    [InlineData("http://example.com:8787")]
    [InlineData("http://192.168.1.20:8787")]
    [InlineData("http://10.0.0.5")]
    [InlineData("ftp://sync.typica.app")]
    [InlineData("ws://sync.typica.app")]
    [InlineData("https://user:pass@sync.typica.app")]
    [InlineData("https://sync.typica.app?foo=bar")]
    [InlineData("https://sync.typica.app#frag")]
    public void RejectsNonLoopbackHttpAndInvalidEndpoints(string raw)
    {
        Assert.Throws<EndpointValidationException>(() => EndpointValidator.NormalizeOrThrow(raw));
        Assert.Null(EndpointValidator.TryNormalize(raw));
    }

    [Fact]
    public void BuildsWebSocketUriUsingMatchingSecurityScheme()
    {
        Assert.Equal(
            new Uri("wss://sync.typica.app/v1/sync/ws"),
            EndpointValidator.BuildWebSocketUri("https://sync.typica.app/"));

        Assert.Equal(
            new Uri("ws://localhost:8787/v1/sync/ws"),
            EndpointValidator.BuildWebSocketUri("http://localhost:8787"));
    }

    [Fact]
    public async Task SyncCoordinatorRejectsNonLoopbackHttpBeforeConfiguringFfi()
    {
        var tempRoot = Path.Combine(Path.GetTempPath(), $"typica-endpoint-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempRoot);
        try
        {
            using var bridge = TypicaWorkspaceBridge.OpenInMemory(Path.Combine(tempRoot, "blobs"));
            await using var coordinator = new SyncHubCoordinator(bridge);

            Assert.Throws<EndpointValidationException>(() =>
                coordinator.Configure(new WorkspaceSyncConfiguration("http://typica.workers.dev")));
            Assert.Null(coordinator.CurrentConfiguration);

            var configured = coordinator.Configure(new WorkspaceSyncConfiguration("https://typica.workers.dev/"));
            Assert.Equal("https://typica.workers.dev", configured.BaseUrl);
        }
        finally
        {
            if (Directory.Exists(tempRoot))
            {
                Directory.Delete(tempRoot, recursive: true);
            }
        }
    }
}

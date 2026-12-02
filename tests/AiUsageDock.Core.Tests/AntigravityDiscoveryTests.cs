using System.Threading.Tasks;
using AiUsageDock.Core.Abstractions;
using AiUsageDock.Core.Providers.Antigravity;
using Xunit;

namespace AiUsageDock.Core.Tests;

public class AntigravityDiscoveryTests
{
    [Fact]
    public void ParseDaemonJson_ValidPayload_ReturnsEndpoint()
    {
        const string json = """
        {
          "pid": 12128,
          "httpsPort": 1481,
          "httpPort": 1482,
          "lsVersion": "2.37.0",
          "csrfToken": "11111111-2222-3333-4444-555555555555"
        }
        """;

        var endpoint = AntigravityProcessDiscovery.ParseDaemonJson(json);

        Assert.NotNull(endpoint);
        Assert.Equal(12128, endpoint!.ProcessId);
        Assert.Equal(1481, endpoint.Port);
        Assert.Equal("11111111-2222-3333-4444-555555555555", endpoint.CsrfToken);
    }

    [Theory]
    [InlineData(null)]
    [InlineData("")]
    [InlineData("{ bad json")]
    [InlineData("""{"pid":0,"httpsPort":1481,"csrfToken":"abc"}""")]
    [InlineData("""{"pid":123,"httpsPort":70000,"csrfToken":"abc"}""")]
    [InlineData("""{"pid":123,"httpsPort":1481,"csrfToken":""}""")]
    public void ParseDaemonJson_InvalidPayloads_ReturnsNull(string? json)
    {
        Assert.Null(AntigravityProcessDiscovery.ParseDaemonJson(json));
    }

    [Fact]
    public async Task DiscoverAsync_PrefersDaemonEndpoint_WhenProbeSucceeds()
    {
        var daemon = new AntigravityEndpoint(12128, 1481, "daemon-token");
        var discovery = new AntigravityProcessDiscovery(
            processEnumerator: () => new[] { (9999, "--app_data_dir antigravity --csrf_token legacy-token") },
            portProber: (port, token, _) => Task.FromResult(port == 1481 && token == "daemon-token"),
            daemonEnumerator: () => new[] { daemon });

        var result = await discovery.DiscoverAsync();

        Assert.True(result.IsSuccess);
        Assert.Equal(daemon, result.Endpoint);
    }

    [Fact]
    public async Task DiscoverAsync_FallsBackToCommandLine_WhenDaemonProbeFails()
    {
        var discovery = new AntigravityProcessDiscovery(
            processEnumerator: () => new[] { (9999, "--app_data_dir antigravity --csrf_token legacy-token") },
            portProber: (port, token, _) => Task.FromResult(token == "legacy-token"),
            daemonEnumerator: () => new[] { new AntigravityEndpoint(12128, 1481, "stale-token") });

        var result = await discovery.DiscoverAsync();

        Assert.True(result.IsSuccess);
        Assert.Equal(9999, result.Endpoint!.ProcessId);
        Assert.Equal("legacy-token", result.Endpoint.CsrfToken);
    }
}

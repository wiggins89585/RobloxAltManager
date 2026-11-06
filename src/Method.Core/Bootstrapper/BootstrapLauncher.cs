using System.Text;

namespace Method.Core.Bootstrapper;

/// <summary>
/// The custom-launcher glue: make sure the latest Roblox player is installed (downloading it with
/// <see cref="RobloxDeployment"/> when needed), and turn the website's roblox-player: URI into the
/// command line RobloxPlayerBeta.exe expects, so Method can launch the client itself.
/// </summary>
public sealed class BootstrapLauncher
{
    private readonly RobloxDeployment _deployment = new();
    private ClientVersion? _pending;      // the version a Check found; installed by InstallPending
    private string? _readyPlayerPath;     // cached path when the latest is already installed
    private DateTimeOffset _checkedAt;

    /// <summary>Returns the player exe path if the latest client is already installed, else null.
    /// Caches the result briefly so a batch of launches only checks the version once.</summary>
    public async Task<string?> PlayerPathIfReadyAsync(CancellationToken ct)
    {
        if (_readyPlayerPath is { } cached && File.Exists(cached) &&
            DateTimeOffset.UtcNow - _checkedAt < TimeSpan.FromMinutes(10))
            return cached;

        var latest = await _deployment.GetLatestAsync(ct);
        _pending = latest;
        _checkedAt = DateTimeOffset.UtcNow;
        if (RobloxDeployment.IsInstalled(latest.Guid))
            return _readyPlayerPath = RobloxDeployment.PlayerPath(latest.Guid);
        _readyPlayerPath = null;
        return null;
    }

    /// <summary>Installs the version the last <see cref="PlayerPathIfReadyAsync"/> found missing, and
    /// returns its player exe path.</summary>
    public async Task<string> InstallPendingAsync(IProgress<BootstrapProgress>? progress, CancellationToken ct)
    {
        var version = _pending ?? await _deployment.GetLatestAsync(ct);
        await _deployment.InstallAsync(version, progress, ct);
        RobloxDeployment.CleanOldVersions(version.Guid);
        _readyPlayerPath = RobloxDeployment.PlayerPath(version.Guid);
        _checkedAt = DateTimeOffset.UtcNow;
        return _readyPlayerPath;
    }

    /// <summary>Converts a roblox-player: URI into RobloxPlayerBeta.exe arguments.</summary>
    public static string ToPlayerArgs(string protocolUri)
    {
        string? ticket = null, placeUrl = null, btid = null, launchTime = null;
        string rloc = "en_us", gloc = "en_us";
        bool play = false, app = false;

        foreach (var part in protocolUri.Split('+'))
        {
            var i = part.IndexOf(':');
            if (i < 0) continue;
            var key = part[..i];
            var val = part[(i + 1)..];
            switch (key)
            {
                case "launchmode": if (val == "play") play = true; else if (val == "app") app = true; break;
                case "gameinfo": ticket = val; break;
                case "placelauncherurl": placeUrl = Uri.UnescapeDataString(val); break;
                case "browsertrackerid": btid = val; break;
                case "launchtime": launchTime = val; break;
                case "robloxLocale": if (val.Length > 0) rloc = val; break;
                case "gameLocale": if (val.Length > 0) gloc = val; break;
            }
        }

        if (app && !play) return "--app";

        var sb = new StringBuilder("--play");
        sb.Append(" -a \"https://auth.roblox.com/\"");
        if (ticket is not null) sb.Append(" -t \"").Append(ticket).Append('"');
        if (placeUrl is not null) sb.Append(" -j \"").Append(placeUrl).Append('"');
        if (btid is not null) sb.Append(" -b ").Append(btid);
        if (launchTime is not null) sb.Append(" --launchtime=").Append(launchTime);
        sb.Append(" --rloc ").Append(rloc).Append(" --gloc ").Append(gloc);
        return sb.ToString();
    }
}

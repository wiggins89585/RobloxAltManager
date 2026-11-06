using System.IO;
using System.IO.Compression;
using System.Net.Http;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Method.Core.Bootstrapper;

/// <summary>The current Roblox player version. <see cref="Guid"/> is the "version-xxxx" upload id
/// used in CDN paths; <see cref="Number"/> is the human version like "0.670.0.6700000".</summary>
public sealed record ClientVersion(string Number, string Guid);

/// <summary>A step in an install/update, for progress reporting.</summary>
public sealed record BootstrapProgress(string Message, int Percent);

/// <summary>
/// Installs and updates the Roblox player client directly from Roblox's own CDN, the way the official
/// bootstrapper (and Bloxstrap) do: read the current version, download its package manifest, fetch
/// each package zip, and extract them into the version folder with the known package→directory map,
/// then write AppSettings.xml. Nothing here is a Roblox modification — it's the stock client.
/// </summary>
public sealed class RobloxDeployment
{
    private const string ClientVersionUrl = "https://clientsettingscdn.roblox.com/v2/client-version/WindowsPlayer";
    private const string CdnBase = "https://setup.rbxcdn.com/";

    private static readonly HttpClient Http = new() { Timeout = TimeSpan.FromMinutes(10) };

    public static string VersionsRoot { get; } = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Roblox", "Versions");

    /// <summary>Which package extracts to which sub-directory of the version folder. This map is the
    /// Roblox client layout; packages not listed extract to the version root.</summary>
    private static readonly IReadOnlyDictionary<string, string> PackageDirs = new Dictionary<string, string>
    {
        ["RobloxApp.zip"] = "",
        ["WebView2.zip"] = "",
        ["WebView2RuntimeInstaller.zip"] = "WebView2RuntimeInstaller",
        ["shaders.zip"] = "shaders",
        ["ssl.zip"] = "ssl",
        ["content-avatar.zip"] = @"content\avatar",
        ["content-configs.zip"] = @"content\configs",
        ["content-fonts.zip"] = @"content\fonts",
        ["content-sky.zip"] = @"content\sky",
        ["content-sounds.zip"] = @"content\sounds",
        ["content-textures2.zip"] = @"content\textures",
        ["content-models.zip"] = @"content\models",
        ["content-platform-fonts.zip"] = @"PlatformContent\pc\fonts",
        ["content-platform-dictionaries.zip"] = @"PlatformContent\pc\shared_compression_dictionaries",
        ["content-terrain.zip"] = @"PlatformContent\pc\terrain",
        ["content-textures3.zip"] = @"PlatformContent\pc\textures",
        ["extracontent-luapackages.zip"] = @"ExtraContent\LuaPackages",
        ["extracontent-translations.zip"] = @"ExtraContent\translations",
        ["extracontent-models.zip"] = @"ExtraContent\models",
        ["extracontent-textures.zip"] = @"ExtraContent\textures",
        ["extracontent-places.zip"] = @"ExtraContent\places",
    };

    private const string AppSettingsXml =
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n" +
        "<Settings>\r\n" +
        "\t<ContentFolder>content</ContentFolder>\r\n" +
        "\t<BaseUrl>http://www.roblox.com</BaseUrl>\r\n" +
        "</Settings>\r\n";

    /// <summary>Fetches the current Windows player version from Roblox.</summary>
    public async Task<ClientVersion> GetLatestAsync(CancellationToken ct)
    {
        await using var s = await Http.GetStreamAsync(ClientVersionUrl, ct);
        var info = await JsonSerializer.DeserializeAsync<ClientVersionInfo>(s, cancellationToken: ct)
                   ?? throw new InvalidDataException("Roblox returned no client version.");
        if (string.IsNullOrEmpty(info.ClientVersionUpload))
            throw new InvalidDataException("Roblox client version response was missing the upload id.");
        return new ClientVersion(info.Version, info.ClientVersionUpload);
    }

    /// <summary>The player executable for an installed version (may not exist yet).</summary>
    public static string PlayerPath(string versionGuid) =>
        Path.Combine(VersionsRoot, versionGuid, "RobloxPlayerBeta.exe");

    /// <summary>True when that version is installed (its player exe is present).</summary>
    public static bool IsInstalled(string versionGuid) => File.Exists(PlayerPath(versionGuid));

    /// <summary>Downloads and extracts all packages for a version into its folder, then writes
    /// AppSettings.xml. Safe to re-run; it overwrites in place.</summary>
    public async Task InstallAsync(ClientVersion version, IProgress<BootstrapProgress>? progress, CancellationToken ct)
    {
        var dir = Path.Combine(VersionsRoot, version.Guid);
        Directory.CreateDirectory(dir);

        progress?.Report(new("Checking for the latest Roblox…", 0));
        var packages = await GetManifestPackagesAsync(version.Guid, ct);
        if (packages.Count == 0) throw new InvalidDataException("Roblox package manifest was empty.");

        var temp = Path.Combine(dir, ".download");
        Directory.CreateDirectory(temp);
        try
        {
            for (var i = 0; i < packages.Count; i++)
            {
                ct.ThrowIfCancellationRequested();
                var pkg = packages[i];
                var pct = (int)((i / (double)packages.Count) * 90) + 5;
                progress?.Report(new($"Downloading Roblox ({i + 1}/{packages.Count})…", pct));

                var zipPath = Path.Combine(temp, pkg);
                await DownloadAsync($"{CdnBase}{version.Guid}-{pkg}", zipPath, ct);

                var target = PackageDirs.TryGetValue(pkg, out var sub) ? Path.Combine(dir, sub) : dir;
                Directory.CreateDirectory(target);
                ExtractOverwrite(zipPath, target);
                File.Delete(zipPath);
            }

            progress?.Report(new("Finishing up…", 97));
            await File.WriteAllTextAsync(Path.Combine(dir, "AppSettings.xml"), AppSettingsXml, ct);

            if (!IsInstalled(version.Guid))
                throw new InvalidDataException("Install finished but RobloxPlayerBeta.exe is missing.");
            progress?.Report(new("Ready.", 100));
        }
        finally
        {
            try { Directory.Delete(temp, recursive: true); } catch { /* best effort */ }
        }
    }

    /// <summary>Removes older installed versions, keeping the one given.</summary>
    public static void CleanOldVersions(string keepGuid)
    {
        if (!Directory.Exists(VersionsRoot)) return;
        foreach (var dir in Directory.GetDirectories(VersionsRoot))
        {
            if (string.Equals(Path.GetFileName(dir), keepGuid, StringComparison.OrdinalIgnoreCase)) continue;
            try { Directory.Delete(dir, recursive: true); } catch { /* in use or denied */ }
        }
    }

    private static async Task<List<string>> GetManifestPackagesAsync(string versionGuid, CancellationToken ct)
    {
        var text = await Http.GetStringAsync($"{CdnBase}{versionGuid}-rbxPkgManifest.txt", ct);
        var lines = text.Replace("\r\n", "\n").Split('\n');
        // Format: "v0", then repeating groups of 4 lines: name, md5, packedSize, size.
        // Just pick out every line that names a .zip package.
        return lines.Select(l => l.Trim())
                    .Where(l => l.EndsWith(".zip", StringComparison.OrdinalIgnoreCase))
                    .Distinct()
                    .ToList();
    }

    private static async Task DownloadAsync(string url, string path, CancellationToken ct)
    {
        using var resp = await Http.GetAsync(url, HttpCompletionOption.ResponseHeadersRead, ct);
        resp.EnsureSuccessStatusCode();
        await using var src = await resp.Content.ReadAsStreamAsync(ct);
        await using var dst = new FileStream(path, FileMode.Create, FileAccess.Write, FileShare.None);
        await src.CopyToAsync(dst, ct);
    }

    private static void ExtractOverwrite(string zipPath, string target)
    {
        using var archive = ZipFile.OpenRead(zipPath);
        foreach (var entry in archive.Entries)
        {
            // Roblox package zips use backslash-free relative paths; keep them inside the target.
            var dest = Path.GetFullPath(Path.Combine(target, entry.FullName));
            if (!dest.StartsWith(Path.GetFullPath(target), StringComparison.OrdinalIgnoreCase)) continue; // zip-slip guard
            if (entry.FullName.EndsWith('/') || entry.FullName.EndsWith('\\') || entry.Name.Length == 0)
            {
                Directory.CreateDirectory(dest);
                continue;
            }
            Directory.CreateDirectory(Path.GetDirectoryName(dest)!);
            entry.ExtractToFile(dest, overwrite: true);
        }
    }

    private sealed class ClientVersionInfo
    {
        [JsonPropertyName("version")] public string Version { get; set; } = "";
        [JsonPropertyName("clientVersionUpload")] public string ClientVersionUpload { get; set; } = "";
    }
}

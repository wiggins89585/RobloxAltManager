using System.IO;
using System.Text.Json;

namespace Method.Core.Launch;

/// <summary>
/// Writes Roblox FastFlags (FFlags) to the client's own ClientAppSettings.json, the same mechanism
/// Bloxstrap uses. These are graphics/performance/quality-of-life settings the client reads at
/// startup — not gameplay hacks. The final set is the user's custom flags merged on top of the
/// low-resource flags (when that mode is on). Writing an empty set removes the file.
/// </summary>
public static class FastFlags
{
    private static string VersionsFolder => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Roblox", "Versions");

    /// <summary>A few ready-made flag sets. Each maps a flag name to its value (as text).</summary>
    public static IReadOnlyDictionary<string, IReadOnlyDictionary<string, string>> Presets { get; } =
        new Dictionary<string, IReadOnlyDictionary<string, string>>
        {
            ["Unlock FPS"] = new Dictionary<string, string> { ["DFIntTaskSchedulerTargetFps"] = "9999" },
            ["Lowest graphics"] = new Dictionary<string, string> { ["DFIntDebugFRMQualityLevelOverride"] = "1" },
            ["Low-resource (FPS 20)"] = new Dictionary<string, string>
            {
                ["DFIntDebugFRMQualityLevelOverride"] = "1",
                ["DFIntTaskSchedulerTargetFps"] = "20",
            },
        };

    /// <summary>Builds the effective flag set and writes it to every installed client version.</summary>
    public static void Sync(IReadOnlyDictionary<string, string>? userFlags, bool lowResource, int fpsCap)
    {
        var flags = new Dictionary<string, object>();
        if (lowResource)
        {
            flags["DFIntDebugFRMQualityLevelOverride"] = 1;   // lowest graphics quality
            if (fpsCap > 0) flags["DFIntTaskSchedulerTargetFps"] = fpsCap;
        }
        if (userFlags is not null)
            foreach (var (k, v) in userFlags)
                if (!string.IsNullOrWhiteSpace(k)) flags[k.Trim()] = Parse(v);

        var json = flags.Count == 0 ? null : JsonSerializer.Serialize(flags, new JsonSerializerOptions { WriteIndented = true });
        WriteToAllVersions(json);
    }

    private static void WriteToAllVersions(string? json)
    {
        if (!Directory.Exists(VersionsFolder)) return;
        foreach (var dir in Directory.GetDirectories(VersionsFolder))
        {
            if (!File.Exists(Path.Combine(dir, "RobloxPlayerBeta.exe"))) continue;
            var file = Path.Combine(dir, "ClientSettings", "ClientAppSettings.json");
            try
            {
                if (json is null)
                {
                    if (File.Exists(file)) File.Delete(file);
                }
                else
                {
                    Directory.CreateDirectory(Path.GetDirectoryName(file)!);
                    File.WriteAllText(file, json);
                }
            }
            catch { /* skip a version we can't write */ }
        }
    }

    /// <summary>Flag values are typed in the JSON: a bool, an integer, or otherwise a string.</summary>
    private static object Parse(string value)
    {
        value = value.Trim();
        if (bool.TryParse(value, out var b)) return b;
        if (long.TryParse(value, out var n)) return n;
        return value;
    }
}

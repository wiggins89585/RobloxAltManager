using System.IO;
using Microsoft.Win32;

namespace Method.App.Services;

/// <summary>
/// Registers Method as the Windows handler for the roblox-player: protocol, so clicking Play on
/// roblox.com in any browser launches through Method (like Bloxstrap). This only touches the
/// current user's registry (no admin), and is fully reversible.
/// </summary>
public static class ProtocolHandler
{
    private const string Protocol = "roblox-player";
    private static string KeyPath => $@"Software\Classes\{Protocol}";

    /// <summary>The path to the running Method executable.</summary>
    public static string ExePath =>
        Environment.ProcessPath ?? Path.Combine(AppContext.BaseDirectory, "Method.exe");

    /// <summary>True when roblox-player: currently points at this Method executable.</summary>
    public static bool IsRegistered()
    {
        try
        {
            using var key = Registry.CurrentUser.OpenSubKey($@"{KeyPath}\shell\open\command");
            return key?.GetValue(null) is string cmd && cmd.Contains(ExePath, StringComparison.OrdinalIgnoreCase);
        }
        catch { return false; }
    }

    /// <summary>Points roblox-player: at this Method executable for the current user.</summary>
    public static void Register()
    {
        using var root = Registry.CurrentUser.CreateSubKey(KeyPath);
        root.SetValue(null, "URL:Roblox Protocol");
        root.SetValue("URL Protocol", "");
        using (var icon = root.CreateSubKey("DefaultIcon"))
            icon.SetValue(null, $"\"{ExePath}\",0");
        using var cmd = root.CreateSubKey(@"shell\open\command");
        cmd.SetValue(null, $"\"{ExePath}\" \"%1\"");
    }

    /// <summary>Removes Method's roblox-player: registration (restores whatever handler comes next).</summary>
    public static void Unregister()
    {
        try { Registry.CurrentUser.DeleteSubKeyTree(KeyPath, throwOnMissingSubKey: false); }
        catch { /* nothing to remove */ }
    }
}

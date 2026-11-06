using System.Diagnostics;
using System.Runtime.InteropServices;

namespace Method.Core.Launch;

/// <summary>
/// Per-process tweaks for a launched client in low-resource mode: below-normal CPU priority and
/// EcoQoS power throttling, so Windows schedules it cheaply and the foreground stays responsive.
/// The FPS/graphics FastFlags that go with low-resource mode are written by <see cref="FastFlags"/>.
/// </summary>
public static class ClientOptimizer
{
    /// <summary>Applies the per-process tweaks (priority + EcoQoS) to a launched client.</summary>
    public static void Apply(int pid)
    {
        try
        {
            using var p = Process.GetProcessById(pid);
            try { p.PriorityClass = ProcessPriorityClass.BelowNormal; } catch { /* may be denied */ }
            try { EnableEcoQoS(p.Handle); } catch { /* unsupported OS */ }
        }
        catch { /* process already gone */ }
    }

    // ---- EcoQoS (PROCESS_POWER_THROTTLING_EXECUTION_SPEED): run the process on efficiency cores at
    //      reduced clocks. Available on Windows 11 / recent Windows 10; the call just fails otherwise. ----

    private const int ProcessPowerThrottling = 4;
    private const uint PowerThrottlingCurrentVersion = 1;
    private const uint ExecutionSpeed = 0x1;

    [StructLayout(LayoutKind.Sequential)]
    private struct ProcessPowerThrottlingState
    {
        public uint Version;
        public uint ControlMask;
        public uint StateMask;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetProcessInformation(IntPtr hProcess, int informationClass, ref ProcessPowerThrottlingState info, int size);

    private static void EnableEcoQoS(IntPtr handle)
    {
        var state = new ProcessPowerThrottlingState
        {
            Version = PowerThrottlingCurrentVersion,
            ControlMask = ExecutionSpeed,
            StateMask = ExecutionSpeed, // 1 = throttle this process
        };
        SetProcessInformation(handle, ProcessPowerThrottling, ref state, Marshal.SizeOf<ProcessPowerThrottlingState>());
    }
}

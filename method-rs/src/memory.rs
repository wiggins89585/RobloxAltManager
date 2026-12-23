//! Hands memory back to Windows: from Roblox clients, from Method itself, and (as admin) system-wide.
use crate::launch::with_process;
use std::ffi::c_void;
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::ProcessStatus::{EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::SystemInformation::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::core::{HSTRING, PCWSTR, w};

/// How full the PC's memory is in percent, and how many GB are free.
pub fn status() -> (u32, f64) {
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: dwLength is set as the API requires.
    let _ = unsafe { GlobalMemoryStatusEx(&mut m) };
    (m.dwMemoryLoad, m.ullAvailPhys as f64 / f64::from(1 << 30))
}

/// Takes back the memory a process isn't using right now. It pages back in when needed.
pub fn trim(pid: u32) -> bool {
    let mut done = false;
    // SAFETY: `with_process` passes a live handle with the rights this call needs.
    with_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA, |h| done = unsafe { EmptyWorkingSet(h) }.is_ok());
    done
}

/// Processor time used so far (in 100 ns steps) and memory in use (in bytes).
pub fn usage(pid: u32) -> Option<(u64, usize)> {
    let mut out = None;
    with_process(pid, PROCESS_QUERY_LIMITED_INFORMATION, |h| {
        let (mut made, mut ended, mut kernel, mut user) = Default::default();
        let mut m = PROCESS_MEMORY_COUNTERS::default();
        // SAFETY: a live handle with the right it needs, and locals of the size given.
        unsafe {
            if GetProcessTimes(h, &mut made, &mut ended, &mut kernel, &mut user).is_ok()
                && GetProcessMemoryInfo(h, &mut m, size_of_val(&m) as u32).is_ok()
            {
                let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
                out = Some((ticks(kernel) + ticks(user), m.WorkingSetSize));
            }
        }
    });
    out
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSetSystemInformation(class: i32, info: *const c_void, len: u32) -> i32;
}

/// Empties every process's unused memory and Windows' standby list. Only works in an elevated process.
pub fn deep_clean() -> bool {
    // SAFETY: the token handle is closed, and every pointer is to a local that outlives its call.
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        for name in [w!("SeProfileSingleProcessPrivilege"), w!("SeIncreaseQuotaPrivilege")] {
            let mut p = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
            p.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
            if LookupPrivilegeValueW(None, name, &mut p.Privileges[0].Luid).is_ok() {
                let _ = AdjustTokenPrivileges(token, false, Some(&p), 0, None, None);
            }
        }
        let _ = CloseHandle(token);
        // SystemMemoryListInformation: empty working sets, flush modified pages, purge the standby list.
        [2i32, 3, 4].iter().all(|cmd| NtSetSystemInformation(80, (cmd as *const i32).cast(), 4) == 0)
    }
}

/// Runs `deep_clean` in an elevated copy of Method. Windows asks the user first.
pub fn deep_clean_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = HSTRING::from(exe.as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: w!("--memclean"),
        ..Default::default()
    };
    // SAFETY: cbSize is set, the strings outlive the call, and the process handle is closed.
    unsafe {
        if ShellExecuteExW(&mut info).is_err() || info.hProcess.is_invalid() {
            return false;
        }
        let mut code = 1;
        let ok = WaitForSingleObject(info.hProcess, 60_000) == WAIT_OBJECT_0 && GetExitCodeProcess(info.hProcess, &mut code).is_ok();
        let _ = CloseHandle(info.hProcess);
        ok && code == 0
    }
}

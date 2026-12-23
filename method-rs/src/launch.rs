//! Everything that touches the Roblox client: launch links, processes, windows and FFlags.
use crate::model::{Bounds, Graphics};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, w};

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Target {
    pub place_id: i64,
    pub job_id: String,
    pub access_code: String,
    pub link_code: String,
}

/// What a pasted place ID, game URL or private-server link contains.
#[derive(Default, Debug, PartialEq)]
pub struct Parsed {
    pub place_id: Option<i64>,
    pub link_code: String,
    pub share_code: String,
}

pub fn parse_link(input: &str) -> Parsed {
    let input = input.trim();
    if let Ok(id) = input.parse() {
        return Parsed { place_id: Some(id), ..Default::default() };
    }
    let lower = input.to_ascii_lowercase();
    let place_id = lower.find("/games/").and_then(|i| {
        let digits: String = input[i + 7..].chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    });
    let query = |key: &str| {
        let q = input.split_once('?').map_or("", |(_, q)| q.split('#').next().unwrap_or(""));
        let hit = q.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| k.eq_ignore_ascii_case(key));
        hit.map(|(_, v)| unescape(v)).unwrap_or_default()
    };
    let is_share = lower.contains("/share") && query("type").eq_ignore_ascii_case("server");
    Parsed {
        place_id,
        link_code: query("privateServerLinkCode"),
        share_code: if is_share { query("code") } else { String::new() },
    }
}

pub fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn unescape(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The roblox-player: link the website's Play button produces.
pub fn player_uri(ticket: &str, t: &Target, tracker: u64, now_ms: i64) -> String {
    let mut q = format!("browserTrackerId={tracker}&placeId={}&isPlayTogetherGame=false", t.place_id);
    let mut add = |key: &str, v: &str| {
        if !v.trim().is_empty() {
            q += &format!("&{key}={}", escape(v.trim()));
        }
    };
    let private = !t.access_code.trim().is_empty() || !t.link_code.trim().is_empty();
    let request = if private {
        add("accessCode", &t.access_code);
        add("linkCode", &t.link_code);
        "RequestPrivateGame"
    } else if !t.job_id.trim().is_empty() {
        add("gameId", &t.job_id);
        "RequestGameJob"
    } else {
        "RequestGame"
    };
    let launcher = escape(&format!("https://assetgame.roblox.com/game/PlaceLauncher.ashx?request={request}&{q}"));
    format!(
        "roblox-player:1+launchmode:play+gameinfo:{ticket}+launchtime:{now_ms}+placelauncherurl:{launcher}\
         +browsertrackerid:{tracker}+robloxLocale:en_us+gameLocale:en_us+channel:+LaunchExp:InApp"
    )
}

pub fn shell_open(uri: &str) -> Result<(), String> {
    // SAFETY: both strings are null-terminated and outlive the call.
    let r = unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(uri), None, None, SW_SHOWNORMAL) };
    if r.0 as isize > 32 { Ok(()) } else { Err("Windows couldn't start Roblox. Is it installed?".into()) }
}

/// Roblox allows one client by checking a named mutex at startup. Holding it first makes every
/// client skip that path. Mutexes belong to a thread, so one parked thread owns it for the app's
/// lifetime, retrying until any Roblox client that got there first has closed.
pub fn hold_singleton() -> Arc<AtomicBool> {
    let active = Arc::new(AtomicBool::new(false));
    let flag = active.clone();
    std::thread::spawn(move || {
        loop {
            // SAFETY: plain handle calls; the handle is closed unless we keep it for good.
            unsafe {
                if let Ok(h) = CreateMutexW(None, false, w!("ROBLOX_singletonMutex")) {
                    if matches!(WaitForSingleObject(h, 0), WAIT_OBJECT_0 | WAIT_ABANDONED) {
                        let _ = CreateEventW(None, true, false, w!("ROBLOX_singletonEvent"));
                        flag.store(true, Ordering::Relaxed);
                        loop {
                            std::thread::park();
                        }
                    }
                    let _ = CloseHandle(h);
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    active
}

/// PIDs of every running Roblox game client.
pub fn client_pids() -> HashSet<u32> {
    let mut pids = HashSet::new();
    // SAFETY: dwSize is set as the API requires and the snapshot handle is closed.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return pids };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            if String::from_utf16_lossy(&e.szExeFile[..len]).eq_ignore_ascii_case("RobloxPlayerBeta.exe") {
                pids.insert(e.th32ProcessID);
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    pids
}

pub fn with_process(pid: u32, access: PROCESS_ACCESS_RIGHTS, f: impl FnOnce(HANDLE)) {
    // SAFETY: the handle is valid for the duration of `f` and closed afterwards.
    unsafe {
        if let Ok(h) = OpenProcess(access, false, pid) {
            f(h);
            let _ = CloseHandle(h);
        }
    }
}

pub fn kill(pid: u32) {
    // Windows reuses PIDs, so make sure it's still a Roblox client.
    if client_pids().contains(&pid) {
        with_process(pid, PROCESS_TERMINATE, |h| unsafe {
            let _ = TerminateProcess(h, 1);
        });
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Speed {
    Full,
    /// Low-resource mode: below-normal priority plus EcoQoS, so the foreground stays responsive.
    Low,
    /// Max alts, for every client but the one in front.
    Idle,
}

pub fn wanted_speed(max_alts: bool, low_resource: bool, in_front: bool) -> Speed {
    match (max_alts, low_resource) {
        (true, _) if in_front => Speed::Full,
        (true, _) => Speed::Idle,
        (false, true) => Speed::Low,
        (false, false) => Speed::Full,
    }
}

pub fn set_speed(pid: u32, speed: Speed) {
    with_process(pid, PROCESS_SET_INFORMATION, |h| unsafe {
        let _ = SetPriorityClass(h, match speed {
            Speed::Full => NORMAL_PRIORITY_CLASS,
            Speed::Low => BELOW_NORMAL_PRIORITY_CLASS,
            Speed::Idle => IDLE_PRIORITY_CLASS,
        });
        let eco = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: if speed == Speed::Full { 0 } else { PROCESS_POWER_THROTTLING_EXECUTION_SPEED },
        };
        let size = size_of_val(&eco) as u32;
        let _ = SetProcessInformation(h, ProcessPowerThrottling, (&raw const eco).cast(), size);
    });
}

/// The FFlags for these graphics settings. Roblox ignores any it no longer allows.
pub fn flags(g: &Graphics, low_resource: bool, low_fps: u32) -> Map<String, Value> {
    let mut f = Map::new();
    let mut set = |k: &str, v: Value| drop(f.insert(k.into(), v));
    if g.enabled {
        if g.fps_cap > 0 {
            set("DFIntTaskSchedulerTargetFps", json!(g.fps_cap));
        }
        if let Some(q) = g.quality.parse::<u32>().ok().filter(|q| (1..=10).contains(q)) {
            set("DFIntDebugFRMQualityLevelOverride", json!(q));
        }
        if let Some(n) = [("Off", 0), ("2x", 2), ("4x", 4), ("8x", 8)].iter().find(|a| a.0 == g.anti_aliasing) {
            set("FIntDebugForceMSAASamples", json!(n.1));
        }
        if let Some(n) = [("Low", 0), ("Medium", 1), ("High", 3)].iter().find(|a| a.0 == g.textures) {
            set("DFFlagTextureQualityOverrideEnabled", json!(true));
            set("DFIntTextureQualityOverride", json!(n.1));
        }
        for (name, flag) in [("Direct3D 11", "D3D11"), ("Vulkan", "Vulkan"), ("OpenGL", "OpenGL")] {
            if g.graphics_api == name {
                set(&format!("FFlagDebugGraphicsPrefer{flag}"), json!(true));
            }
        }
        if g.no_grass {
            for k in ["FIntFRMMinGrassDistance", "FIntFRMMaxGrassDistance", "FIntRenderGrassDetailStrands"] {
                set(k, json!(0));
            }
        }
        if g.gray_sky {
            set("FFlagDebugSkyGray", json!(true));
        }
        if g.no_shadows {
            set("FIntRenderShadowIntensity", json!(0));
        }
    }
    if low_resource {
        set("DFIntDebugFRMQualityLevelOverride", json!(1));
        if low_fps > 0 {
            set("DFIntTaskSchedulerTargetFps", json!(low_fps));
        }
    }
    f
}

/// Swaps the flags we wrote last time for the new ones and leaves any others alone.
fn apply_flags(flags: &mut Map<String, Value>, old: &Map<String, Value>, new: &Map<String, Value>) {
    flags.retain(|k, v| old.get(k) != Some(v));
    flags.extend(new.clone());
}

/// Every version of the normal Roblox install. Empty when another launcher manages Roblox.
pub fn roblox_versions() -> Vec<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    let dirs = std::fs::read_dir(local.join("Roblox/Versions")).into_iter().flatten().flatten().map(|d| d.path());
    dirs.filter(|d| d.join("RobloxPlayerBeta.exe").exists()).collect()
}

/// Writes the FFlags Roblox reads when a client starts, for every installed version.
pub fn sync_flags(old: &Map<String, Value>, new: &Map<String, Value>) {
    for dir in roblox_versions() {
        let file = dir.join("ClientSettings/ClientAppSettings.json");
        let before: Map<String, Value> = match std::fs::read(&file) {
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(m) => m,
                Err(_) => continue, // not ours to repair
            },
            Err(_) => Map::new(),
        };
        let mut after = before.clone();
        apply_flags(&mut after, old, new);
        if after == before {
            continue;
        }
        // Best effort: a version folder we can't write just keeps its current settings.
        if after.is_empty() {
            let _ = std::fs::remove_file(&file);
        } else if let Ok(json) = serde_json::to_vec_pretty(&after) {
            let _ = crate::model::write_atomic(&file, &json);
        }
    }
}

/// The client's main window, once it has one.
pub fn main_window(pid: u32) -> Option<HWND> {
    struct Find(u32, Option<HWND>);
    unsafe extern "system" fn visit(h: HWND, p: LPARAM) -> BOOL {
        // SAFETY: `p` is the `Find` below, alive for the whole EnumWindows call.
        unsafe {
            let find = &mut *(p.0 as *mut Find);
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            if pid == find.0 && !owned && IsWindowVisible(h).as_bool() {
                find.1 = Some(h);
                return false.into();
            }
            true.into()
        }
    }
    let mut find = Find(pid, None);
    // SAFETY: see `visit`. Stopping early reports an error, which is expected.
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(&raw mut find as isize));
    }
    find.1
}

/// The process whose window the user is looking at.
pub fn front_pid() -> u32 {
    let mut pid = 0;
    // SAFETY: no window in front gives a null handle, which leaves `pid` at 0.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid)) };
    pid
}

pub fn window_bounds(h: HWND) -> Option<Bounds> {
    let mut r = RECT::default();
    // SAFETY: a stale handle just fails. A minimized window reports a fake off-screen position.
    unsafe {
        if IsIconic(h).as_bool() || GetWindowRect(h, &mut r).is_err() {
            return None;
        }
    }
    let b = Bounds { x: r.left, y: r.top, width: r.right - r.left, height: r.bottom - r.top };
    (b.width > 0 && b.height > 0).then_some(b)
}

/// `small` skips asking Roblox about the size, since it refuses anything under 800x600.
pub fn place_window(h: HWND, b: Bounds, small: bool) {
    // SAFETY: a stale handle just fails. Restoring first matters: moving a maximized window is ignored.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE); // SW_RESTORE would also bring it to the front
        } else if IsZoomed(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let ask = if small { SWP_NOSENDCHANGING } else { SET_WINDOW_POS_FLAGS(0) };
        let _ = SetWindowPos(h, None, b.x, b.y, b.width, b.height, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | ask);
    }
}

pub fn minimize(windows: &[HWND]) {
    for &h in windows {
        // SAFETY: a stale handle just fails.
        let _ = unsafe { ShowWindow(h, SW_MINIMIZE) };
    }
}

/// Takes the title bar and border off, or puts them back. True if there was anything to change.
pub fn set_borderless(h: HWND, on: bool) -> bool {
    // SAFETY: a stale handle just fails.
    unsafe {
        let style = GetWindowLongPtrW(h, GWL_STYLE);
        // A window that never had a title bar, such as a fullscreen game, isn't ours to change.
        if (style & WS_CAPTION.0 as isize == WS_CAPTION.0 as isize) != on || !IsWindow(Some(h)).as_bool() {
            return false;
        }
        let frame = WS_OVERLAPPEDWINDOW.0 as isize;
        SetWindowLongPtrW(h, GWL_STYLE, if on { style & !frame } else { style | frame });
        let _ = SetWindowPos(h, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    }
    true
}

pub fn set_title(h: HWND, title: &str) {
    let mut now = [0; 256];
    // SAFETY: a stale handle just fails. A hung window would make SetWindowText wait for it.
    unsafe {
        let len = GetWindowTextW(h, &mut now) as usize;
        if String::from_utf16_lossy(&now[..len]) != title && !IsHungAppWindow(h).as_bool() {
            let _ = SetWindowTextW(h, &HSTRING::from(title));
        }
    }
}

/// Tiles the windows over the work area of the monitor holding the first one.
pub fn arrange(windows: &[HWND], columns: usize, gap: i32, small: bool) {
    let Some(&first) = windows.first() else { return };
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: cbSize is set as the API requires.
    if !unsafe { GetMonitorInfoW(MonitorFromWindow(first, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool() {
        return;
    }
    for (&h, b) in windows.iter().zip(grid(mi.rcWork, windows.len(), columns, gap)) {
        place_window(h, b, small);
    }
}

/// `columns` = 0 picks the squarest grid.
fn grid(area: RECT, n: usize, columns: usize, gap: i32) -> Vec<Bounds> {
    let auto = (n as f64).sqrt().ceil() as usize;
    let cols = if columns == 0 { auto } else { columns }.clamp(1, n.max(1)) as i32;
    let rows = (n as i32 + cols - 1) / cols;
    let width = (area.right - area.left - gap * (cols + 1)) / cols;
    let height = (area.bottom - area.top - gap * (rows + 1)) / rows.max(1);
    (0..n as i32)
        .map(|i| Bounds {
            x: area.left + gap + i % cols * (width + gap),
            y: area.top + gap + i / cols * (height + gap),
            width,
            height,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        assert_eq!(parse_link(" 1818 ").place_id, Some(1818));
        let p = parse_link("https://www.roblox.com/games/920587237/Adopt-Me?privateServerLinkCode=a%2Bb#x");
        assert_eq!((p.place_id, p.link_code.as_str()), (Some(920587237), "a+b"));
        assert_eq!(parse_link("https://www.roblox.com/share?code=abc&type=Server").share_code, "abc");
        assert_eq!(parse_link("https://www.roblox.com/share?code=abc&type=Profile").share_code, "");
        assert_eq!(parse_link("nonsense %é%"), Parsed::default());
        assert_eq!(unescape("100%é%2"), "100%é%2");
    }

    #[test]
    fn uri_picks_the_join_mode() {
        let t = Target { place_id: 5, ..Default::default() };
        let uri = |t: &Target| unescape(&player_uri("TICKET", t, 7, 9));
        assert!(uri(&t).contains("request=RequestGame&browserTrackerId=7&placeId=5"));
        assert!(uri(&Target { job_id: "j".into(), ..t.clone() }).contains("request=RequestGameJob&"));
        let private = Target { job_id: "j".into(), link_code: "l".into(), ..t };
        assert!(uri(&private).contains("request=RequestPrivateGame&") && uri(&private).contains("linkCode=l"));
    }

    #[test]
    fn flags_leave_the_users_own_alone() {
        let g = Graphics { enabled: true, fps_cap: 60, quality: "5".into(), no_grass: true, ..Default::default() };
        let (on, off) = (flags(&g, false, 20), flags(&Graphics { enabled: false, ..g.clone() }, false, 20));
        assert_eq!((on.len(), off.len()), (5, 0));
        let mine = Map::from_iter([("FIntMine".to_string(), json!(3))]);
        let mut f = mine.clone();
        apply_flags(&mut f, &off, &off);
        assert_eq!(f, mine);
        apply_flags(&mut f, &off, &on);
        assert_eq!((&f["DFIntTaskSchedulerTargetFps"], &f["FIntMine"]), (&json!(60), &json!(3)));
        // Low-resource mode wins over the graphics settings.
        let low = flags(&g, true, 20);
        apply_flags(&mut f, &on, &low);
        assert_eq!((&f["DFIntTaskSchedulerTargetFps"], &f["DFIntDebugFRMQualityLevelOverride"]), (&json!(20), &json!(1)));
        apply_flags(&mut f, &low, &off);
        assert_eq!(f, mine);
    }

    #[test]
    fn only_the_client_in_front_runs_at_full_speed() {
        assert_eq!(wanted_speed(true, true, true), Speed::Full);
        assert_eq!(wanted_speed(true, false, false), Speed::Idle);
        assert_eq!(wanted_speed(false, true, true), Speed::Low);
        assert_eq!(wanted_speed(false, false, false), Speed::Full);
    }

    #[test]
    fn windows_accepts_speed_and_trim() {
        let me = std::process::id();
        for (speed, class) in [(Speed::Idle, IDLE_PRIORITY_CLASS), (Speed::Low, BELOW_NORMAL_PRIORITY_CLASS), (Speed::Full, NORMAL_PRIORITY_CLASS)] {
            set_speed(me, speed);
            assert_eq!(unsafe { GetPriorityClass(GetCurrentProcess()) }, class.0);
        }
        assert!(crate::memory::trim(me));
        assert!(!crate::memory::trim(0));
    }

    #[test]
    fn grid_fits_the_work_area() {
        let area = RECT { left: 0, top: 0, right: 1000, bottom: 600 };
        for n in 1..12 {
            for b in grid(area, n, 0, 4) {
                assert!(b.x >= 0 && b.y >= 0 && b.x + b.width <= 1000 && b.y + b.height <= 600);
            }
        }
        assert_eq!(grid(area, 4, 1, 4).len(), 4);
    }
}

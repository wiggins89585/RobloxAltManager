//! Global hotkeys, the macro recorder and anti-AFK.
//!
//! One thread owns the hotkeys and the recording hooks, because Windows delivers both to the thread
//! that asked for them. It must stay quick: while it records, all mouse and key input waits for it.
use crate::launch;
use crate::ops::Core;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// What a hotkey can do: AltManager's name, which settings.json uses, and the one shown here.
pub const ACTIONS: [(&str, &str); 9] = [
    ("Show Alt Manager", "Show Method"),
    ("Launch selected", "Launch the selected accounts"),
    ("Arrange windows", "Arrange game windows"),
    ("Minimize all clients", "Minimize every client"),
    ("Close all clients", "Close every client"),
    ("Toggle Max alts", "Turn Max alts on or off"),
    ("Toggle anti-AFK", "Turn anti-AFK on or off"),
    (RECORD, "Record or stop a macro"),
    (PLAY, "Play or stop the macro"),
];
const RECORD: &str = "Record / stop macro";
pub const PLAY: &str = "Play / stop macro";

/// One recorded input. Files are the same as AltManager's.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Event {
    /// Milliseconds since recording started.
    pub t: i64,
    /// 0 move, 1/2 left down/up, 3/4 right, 5/6 middle, 7 wheel, 8/9 key down/up.
    pub kind: u8,
    pub x: i32,
    pub y: i32,
    /// Key code, or wheel distance.
    pub data: i32,
}

pub struct Macro {
    pub events: Vec<Event>,
    pub recording: Option<Instant>,
}

pub static MACRO: Mutex<Macro> = Mutex::new(Macro { events: vec![], recording: None });
pub static PLAYING: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
/// Held while Method sends input, so a macro and anti-AFK never mix.
static SENDING: Mutex<()> = Mutex::new(());
/// Hotkeys are off while the user picks a new one, or pressing an old one would run it.
static PICKING: AtomicBool = AtomicBool::new(false);
static PLAY_KEY_WORKS: AtomicBool = AtomicBool::new(false);
static THREAD: AtomicU32 = AtomicU32::new(0);

const RELOAD: u32 = WM_APP;
const TOGGLE_RECORDING: u32 = WM_APP + 1;

fn post(msg: u32) {
    // SAFETY: a plain message; before the thread exists this just fails.
    let _ = unsafe { PostThreadMessageW(THREAD.load(Relaxed), msg, WPARAM(0), LPARAM(0)) };
}

/// Call after changing the hotkeys. `picking` turns them all off for now.
pub fn reload_hotkeys(picking: bool) {
    PICKING.store(picking, Relaxed);
    post(RELOAD);
}

/// The Record button.
pub fn toggle_recording() {
    post(TOGGLE_RECORDING);
}

pub fn start(core: Arc<Core>) {
    std::thread::spawn(move || {
        let mut msg = MSG::default();
        let mut hooks: Vec<HHOOK> = vec![];
        // SAFETY: the first call creates this thread's message queue, so `post` works from here on.
        unsafe {
            let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
            THREAD.store(GetCurrentThreadId(), Relaxed);
        }
        register(&core);
        // SAFETY: `msg` is valid for every call.
        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
            match msg.message {
                RELOAD => register(&core),
                TOGGLE_RECORDING => record(&core, &mut hooks, true),
                WM_HOTKEY => match ACTIONS.get(msg.wParam.0) {
                    Some((RECORD, _)) => record(&core, &mut hooks, false),
                    Some((action, _)) => {
                        let core = core.clone();
                        std::thread::spawn(move || core.hotkey(action));
                    }
                    None => {}
                },
                _ => {}
            }
        }
    });
}

fn register(core: &Core) {
    let keys = ACTIONS.map(|(action, _)| core.lock().settings.tools.keys(action).to_owned());
    let mut taken = vec![];
    PLAY_KEY_WORKS.store(false, Relaxed);
    for (i, keys) in keys.iter().enumerate() {
        // SAFETY: hotkeys without a window belong to this thread; ids are their place in ACTIONS.
        unsafe {
            let _ = UnregisterHotKey(None, i as i32);
            let Some((mods, vk)) = parse_keys(keys).filter(|_| !PICKING.load(Relaxed)) else { continue };
            if RegisterHotKey(None, i as i32, mods | MOD_NOREPEAT, vk).is_err() {
                taken.push(keys.as_str());
            } else if ACTIONS[i].0 == PLAY {
                PLAY_KEY_WORKS.store(true, Relaxed);
            }
        }
    }
    if !taken.is_empty() {
        core.lock().log(true, format!("These hotkeys are already in use, so they won't work here: {}", taken.join(", ")));
        core.ctx.request_repaint();
    }
}

/// "Ctrl+Alt+M" → what Windows wants. A modifier is required, or normal typing would trigger it.
pub fn parse_keys(text: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let (mut mods, mut vk) = (HOT_KEY_MODIFIERS(0), None);
    for part in text.split('+').map(str::trim) {
        let lower = part.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            "space" => vk = Some(0x20),
            "pageup" => vk = Some(0x21),
            "pagedown" => vk = Some(0x22),
            "end" => vk = Some(0x23),
            "home" => vk = Some(0x24),
            "left" => vk = Some(0x25),
            "up" => vk = Some(0x26),
            "right" => vk = Some(0x27),
            "down" => vk = Some(0x28),
            "insert" => vk = Some(0x2D),
            _ => {
                let f = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n));
                // AltManager writes digits as D0 to D9.
                let one = if lower.len() == 2 { lower.strip_prefix('d').unwrap_or(&lower) } else { &lower };
                vk = Some(match (f, one.as_bytes()) {
                    (Some(n), _) => 0x6F + n,
                    (None, [c]) if c.is_ascii_alphanumeric() => u32::from(c.to_ascii_uppercase()),
                    _ => return None,
                });
            }
        }
    }
    vk.filter(|_| mods.0 != 0).map(|vk| (mods, vk))
}

// ---------- Recording ----------

fn record(core: &Core, hooks: &mut Vec<HHOOK>, by_button: bool) {
    if !hooks.is_empty() {
        for h in hooks.drain(..) {
            // SAFETY: each hook was set below, on this thread.
            let _ = unsafe { UnhookWindowsHookEx(h) };
        }
        let mut m = MACRO.lock().unwrap();
        m.recording = None;
        m.events = tidy(std::mem::take(&mut m.events), by_button);
    } else if !PLAYING.load(Relaxed) {
        *MACRO.lock().unwrap() = Macro { events: vec![], recording: Some(Instant::now()) };
        // SAFETY: both callbacks are plain functions in this program, and this thread pumps messages.
        unsafe {
            let module = GetModuleHandleW(None).ok().map(Into::into);
            for (kind, f) in [(WH_MOUSE_LL, on_mouse as HookFn), (WH_KEYBOARD_LL, on_key)] {
                hooks.extend(SetWindowsHookExW(kind, Some(f), module, 0));
            }
        }
        if hooks.is_empty() {
            MACRO.lock().unwrap().recording = None;
            core.lock().messages.push("Windows didn't let Method record input.".into());
        }
    }
    core.ctx.request_repaint();
}

type HookFn = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;

unsafe extern "system" fn on_mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: for code >= 0 Windows passes a valid MSLLHOOKSTRUCT.
    unsafe {
        if code >= 0 {
            let d = &*(l.0 as *const MSLLHOOKSTRUCT);
            let kind = match w.0 as u32 {
                WM_MOUSEMOVE => Some(0),
                WM_LBUTTONDOWN => Some(1),
                WM_LBUTTONUP => Some(2),
                WM_RBUTTONDOWN => Some(3),
                WM_RBUTTONUP => Some(4),
                WM_MBUTTONDOWN => Some(5),
                WM_MBUTTONUP => Some(6),
                WM_MOUSEWHEEL => Some(7),
                _ => None,
            };
            if let Some(kind) = kind.filter(|_| d.flags & LLMHF_INJECTED == 0) {
                let data = if kind == 7 { i32::from((d.mouseData >> 16) as i16) } else { 0 };
                add(Event { t: 0, kind, x: d.pt.x, y: d.pt.y, data });
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

unsafe extern "system" fn on_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: for code >= 0 Windows passes a valid KBDLLHOOKSTRUCT.
    unsafe {
        if code >= 0 {
            let d = &*(l.0 as *const KBDLLHOOKSTRUCT);
            if !d.flags.contains(LLKHF_INJECTED) {
                let kind = if matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN) { 8 } else { 9 };
                add(Event { t: 0, kind, x: 0, y: 0, data: d.vkCode as i32 });
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

fn add(mut e: Event) {
    let mut m = MACRO.lock().unwrap();
    if let Some(start) = m.recording {
        e.t = start.elapsed().as_millis() as i64;
        push(&mut m.events, e);
    }
}

/// A mouse can report 1000 moves a second. One every 15 ms, plus where it stopped, is plenty.
fn push(events: &mut Vec<Event>, e: Event) {
    if let [.., a, b] = events.as_mut_slice()
        && (a.kind, b.kind, e.kind) == (0, 0, 0)
        && b.t - a.t < 15
    {
        *b = e;
    } else {
        events.push(e);
    }
}

/// Drops the click on the Stop button, and presses or releases with no partner. Those come from the
/// hotkey that started or stopped the recording, and would leave Ctrl and Alt stuck down.
fn tidy(mut events: Vec<Event>, by_button: bool) -> Vec<Event> {
    if by_button && events.iter().rev().find(|e| e.kind != 0).is_some_and(|e| e.kind == 2) {
        let click = events.iter().rposition(|e| e.kind == 1).unwrap_or(0);
        events.truncate(click);
    }
    let mut keep = vec![true; events.len()];
    let mut down: HashMap<(u8, i32), Vec<usize>> = HashMap::new();
    for (i, e) in events.iter().enumerate() {
        match e.kind {
            1 | 3 | 5 | 8 => down.entry((e.kind, e.data)).or_default().push(i),
            2 | 4 | 6 | 9 => keep[i] = down.remove(&(e.kind - 1, e.data)).is_some(),
            _ => {}
        }
    }
    for i in down.into_values().flatten() {
        keep[i] = false;
    }
    let mut keep = keep.into_iter();
    events.retain(|_| keep.next().unwrap());
    events
}

/// Reads a saved macro. Out-of-range values in a hand-edited file are dropped or clamped.
pub fn load(json: &[u8]) -> Result<Vec<Event>, String> {
    let mut events: Vec<Event> = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    events.retain(|e| e.kind <= 9);
    for e in &mut events {
        e.t = e.t.clamp(0, 86_400_000);
    }
    Ok(events)
}

// ---------- Playing ----------

/// Starts the macro, or stops it if it's playing. `loops` = 0 repeats until stopped.
pub fn toggle_playing(core: &Arc<Core>, loops: u32, speed: f64) -> Result<(), String> {
    if PLAYING.load(Relaxed) {
        STOP.store(true, Relaxed);
        return Ok(());
    }
    let events = {
        let m = MACRO.lock().unwrap();
        if m.recording.is_some() || m.events.is_empty() {
            return Err("Record or load a macro first.".into());
        }
        m.events.clone()
    };
    if !PLAY_KEY_WORKS.load(Relaxed) {
        // The macro moves the mouse, so the Stop button alone can be impossible to hit.
        return Err("Set a hotkey for playing and stopping the macro first, so you can always stop it.".into());
    }
    if PLAYING.swap(true, Relaxed) {
        return Ok(());
    }
    STOP.store(false, Relaxed);
    let core = core.clone();
    std::thread::spawn(move || {
        {
            let _alone = SENDING.lock().unwrap();
            play(&events, loops, speed.clamp(0.1, 10.0), &STOP, send);
        }
        PLAYING.store(false, Relaxed);
        core.ctx.request_repaint();
    });
    Ok(())
}

fn play(events: &[Event], loops: u32, speed: f64, stop: &AtomicBool, mut send: impl FnMut(&Event)) {
    let wait = |until: Instant| {
        while !stop.load(Relaxed) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
        false
    };
    let mut held: Vec<Event> = vec![];
    let mut round = 0;
    'all: while loops == 0 || round < loops {
        round += 1;
        let start = Instant::now();
        for e in events {
            if !wait(start + Duration::from_secs_f64(e.t as f64 / 1000.0 / speed)) {
                break 'all;
            }
            send(e);
            match e.kind {
                1 | 3 | 5 | 8 => held.push(e.clone()),
                2 | 4 | 6 | 9 => held.retain(|h| (h.kind + 1, h.data) != (e.kind, e.data)),
                _ => {}
            }
        }
        if !wait(Instant::now() + Duration::from_millis(200)) {
            break;
        }
    }
    // Stopping halfway mustn't leave a key or button down.
    for h in held {
        send(&Event { kind: h.kind + 1, ..h });
    }
}

fn send(e: &Event) {
    match e.kind {
        0 => mouse_at(e.x, e.y, MOUSE_EVENT_FLAGS(0)),
        1 => mouse_at(e.x, e.y, MOUSEEVENTF_LEFTDOWN),
        2 => mouse_at(e.x, e.y, MOUSEEVENTF_LEFTUP),
        3 => mouse_at(e.x, e.y, MOUSEEVENTF_RIGHTDOWN),
        4 => mouse_at(e.x, e.y, MOUSEEVENTF_RIGHTUP),
        5 => mouse_at(e.x, e.y, MOUSEEVENTF_MIDDLEDOWN),
        6 => mouse_at(e.x, e.y, MOUSEEVENTF_MIDDLEUP),
        7 => mouse(MOUSEINPUT { dwFlags: MOUSEEVENTF_WHEEL, mouseData: e.data as u32, ..Default::default() }),
        _ => key(e.data as u16, e.kind == 9),
    }
}

fn mouse(mi: MOUSEINPUT) {
    // SAFETY: a fully initialised INPUT of the matching kind.
    unsafe { SendInput(&[INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }], size_of::<INPUT>() as i32) };
}

/// Moves to a pixel and presses there. A real move, since Roblox ignores a cursor that just appears.
fn mouse_at(x: i32, y: i32, button: MOUSE_EVENT_FLAGS) {
    // SAFETY: plain queries.
    let [left, top, width, height] =
        [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN].map(|m| unsafe { GetSystemMetrics(m) });
    mouse(MOUSEINPUT {
        dx: absolute(x - left, width),
        dy: absolute(y - top, height),
        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | button,
        ..Default::default()
    });
}

/// Windows divides the screens into 65536 steps. This picks the one in the middle of the pixel.
fn absolute(pixel: i32, size: i32) -> i32 {
    ((i64::from(pixel) * 2 + 1) * 32768).div_euclid(i64::from(size.max(1))) as i32
}

fn key(vk: u16, up: bool) {
    // SAFETY: a plain lookup, then a fully initialised INPUT of the matching kind.
    unsafe {
        // Games read the scan code; an 0xE0 prefix marks arrows and the like.
        let scan = MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC_EX);
        let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
        if scan & 0xE000 == 0xE000 {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        let ki = KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan as u16 & 0xFF, dwFlags: flags, ..Default::default() };
        SendInput(&[INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }], size_of::<INPUT>() as i32);
    }
}

// ---------- Anti-AFK ----------

/// Brings a window to the front, even while another app has focus. False if Windows refused.
pub fn focus(h: HWND) -> bool {
    // SAFETY: a stale handle just fails; the input queues are always detached again.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let front = GetWindowThreadProcessId(GetForegroundWindow(), None);
        let me = GetCurrentThreadId();
        let attached = front != 0 && front != me && AttachThreadInput(me, front, true).as_bool();
        // Windows only lets a program that just had input take the front. An Alt tap counts.
        key(VK_MENU.0, false);
        key(VK_MENU.0, true);
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        if attached {
            let _ = AttachThreadInput(me, front, false);
        }
        std::thread::sleep(Duration::from_millis(150));
        GetForegroundWindow() == h
    }
}

/// Gives each client one small input and puts the user's window and cursor back.
/// Returns how many it couldn't reach, or nothing if a macro is in the way.
pub fn anti_afk(pids: &[u32], jump: bool) -> Option<usize> {
    let _alone = SENDING.try_lock().ok()?;
    if MACRO.lock().unwrap().recording.is_some() {
        return None;
    }
    let mut missed = 0;
    // SAFETY: stale handles just fail.
    unsafe {
        let front = GetForegroundWindow();
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        for h in pids.iter().filter_map(|&p| launch::main_window(p)) {
            let minimized = IsIconic(h).as_bool();
            // Without this check the input would land in whatever the user is doing.
            if !focus(h) {
                missed += 1;
            } else if jump {
                key(VK_SPACE.0, false);
                std::thread::sleep(Duration::from_millis(60));
                key(VK_SPACE.0, true);
            } else if let Some(b) = launch::window_bounds(h) {
                let (x, y) = (b.x + b.width / 2, b.y + b.height / 2);
                for dx in [0, 4, 0] {
                    mouse_at(x + dx, y, MOUSE_EVENT_FLAGS(0));
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
            std::thread::sleep(Duration::from_millis(100));
            if minimized {
                let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            }
        }
        let _ = SetCursorPos(cursor.x, cursor.y);
        if !front.is_invalid() {
            focus(front);
        }
    }
    Some(missed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(t: i64, kind: u8, data: i32) -> Event {
        Event { t, kind, data, ..Default::default() }
    }

    #[test]
    fn hotkeys() {
        assert_eq!(parse_keys("Ctrl+Alt+M"), Some((MOD_CONTROL | MOD_ALT, 0x4D)));
        assert_eq!(parse_keys("shift + F12"), Some((MOD_SHIFT, 0x7B)));
        assert_eq!(parse_keys("Ctrl+D5"), Some((MOD_CONTROL, 0x35)));
        assert_eq!(parse_keys("Ctrl+D"), Some((MOD_CONTROL, 0x44)));
        for bad in ["", "M", "Ctrl", "Ctrl+F25", "Ctrl+é", "Ctrl+nope"] {
            assert_eq!(parse_keys(bad), None, "{bad}");
        }
        for (action, _) in ACTIONS {
            let keys = crate::model::Tools::default().keys(action).to_owned();
            assert!(keys.is_empty() || parse_keys(&keys).is_some(), "{keys}");
        }
    }

    #[test]
    fn recording_drops_the_keys_that_controlled_it() {
        let (ctrl, r, w) = (0xA2, 0x52, 0x57);
        // Ctrl+R started it (its releases come first) and stopped it (its presses come last).
        let got = tidy(vec![e(0, 9, r), e(1, 9, ctrl), e(5, 8, w), e(6, 8, w), e(9, 9, w), e(20, 8, r), e(21, 9, r), e(30, 8, ctrl), e(31, 8, r)], false);
        assert_eq!(got, [e(5, 8, w), e(6, 8, w), e(9, 9, w), e(20, 8, r), e(21, 9, r)]);
        let clicks = vec![e(1, 1, 0), e(2, 2, 0), e(3, 0, 0), e(4, 1, 0), e(5, 2, 0)];
        assert_eq!(tidy(clicks.clone(), true).len(), 3);
        assert_eq!(tidy(clicks, false).len(), 5);
    }

    #[test]
    fn a_fast_mouse_keeps_its_path() {
        let mut all = vec![];
        for t in 0..=100 {
            push(&mut all, e(t, 0, 0));
        }
        assert!((6..=9).contains(&all.len()), "{}", all.len());
        assert_eq!(all.last().unwrap().t, 100);
    }

    #[test]
    fn plays_in_order_and_lets_go_when_stopped() {
        let stop = AtomicBool::new(false);
        let events = [e(0, 8, 1), e(20, 9, 1), e(40, 8, 2), e(60_000, 9, 2)];
        let mut sent = vec![];
        let start = Instant::now();
        play(&events[..2], 2, 2.0, &stop, |e| sent.push((e.kind, e.data)));
        assert_eq!(sent, [(8, 1), (9, 1), (8, 1), (9, 1)]);
        assert!(start.elapsed() >= Duration::from_millis(420));

        sent.clear();
        play(&events, 0, 1.0, &stop, |e| {
            sent.push((e.kind, e.data));
            stop.store(e.data == 2, Relaxed);
        });
        assert_eq!(sent, [(8, 1), (9, 1), (8, 2), (9, 2)]);
    }

    #[test]
    fn mouse_lands_on_the_pixel() {
        for size in [800, 1920, 2560, 4480] {
            for p in 0..size {
                assert_eq!(i64::from(absolute(p, size)) * i64::from(size) / 65536, i64::from(p));
            }
        }
    }

    /// Presses F24 on this PC for real, so run it by hand.
    #[test]
    #[ignore]
    fn windows_accepts_input() {
        let down = || unsafe { GetAsyncKeyState(i32::from(VK_F24.0)) } < 0;
        key(VK_F24.0, false);
        std::thread::sleep(Duration::from_millis(30));
        assert!(down());
        key(VK_F24.0, true);
        std::thread::sleep(Duration::from_millis(30));
        assert!(!down());
    }

    #[test]
    fn macro_files() {
        let saved = br#"[{"T":-5,"Kind":0,"X":3,"Y":4,"Data":0},{"T":9,"Kind":8,"X":0,"Y":0,"Data":65},{"T":1,"Kind":77}]"#;
        let got = load(saved).unwrap();
        assert_eq!(got, [Event { x: 3, y: 4, ..Default::default() }, e(9, 8, 65)]);
        assert_eq!(load(&serde_json::to_vec(&got).unwrap()).unwrap(), got);
        assert!(load(b"{}").is_err());
    }
}

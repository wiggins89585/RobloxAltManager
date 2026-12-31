//! Browser windows. Each runs in its own short-lived process (`method.exe --web`), so WebView2
//! costs nothing until it's needed and can't take the manager down. The job, including any
//! secrets, goes in over stdin and the outcome comes back over stdout, never the command line.
use crate::model::data_dir;
use crate::roblox::{Api, COOKIE, Session, parse_proxy, totp};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use std::time::{Duration, Instant};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::{Icon, WindowBuilder};
use tao::{dpi::LogicalSize, platform::windows::IconExtWindows};
use webview2_com::{BasicAuthenticationRequestedEventHandler, Microsoft::Web::WebView2::Win32::*};
use windows::core::{HSTRING, Interface};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows, cookie::Cookie};

#[derive(Clone, Serialize, Deserialize)]
pub enum Kind {
    /// Sign in; fills the form itself when a password is given.
    Login,
    Signup { month: u32, day: u32, year: i32, gender: String },
    /// Browse as `session`.
    Browse,
    Join { user_id: i64, group_id: i64 },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub kind: Kind,
    pub title: String,
    pub username: String,
    pub password: String,
    pub totp: String,
    pub cookie: String,
    pub proxy: String,
    /// Browser profile folder; empty = the shared login profile, which Roblox sees as one returning device.
    pub profile: String,
}

#[derive(Clone, Copy, Default, PartialEq, Debug, Serialize, Deserialize)]
pub enum End {
    #[default]
    Closed,
    SignedIn,
    WrongPassword,
    Joined,
    Pending,
    Refused,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Outcome {
    pub end: End,
    pub cookie: String,
    /// The username used in the end; sign-up may have had to pick another.
    pub username: String,
}

// ---------- Manager side ----------

fn spawn(job: &Job, out: Stdio) -> std::io::Result<std::process::Child> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--web")
        .stdin(Stdio::piped())
        .stdout(out)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    child.stdin.take().expect("stdin is piped").write_all(&serde_json::to_vec(job)?)?;
    Ok(child)
}

/// Opens a browser window and leaves it to the user.
pub fn open(job: &Job) -> Result<(), String> {
    spawn(job, Stdio::null()).map(drop).map_err(|e| format!("Couldn't open the browser window: {e}"))
}

/// Opens a browser window and waits for it; setting `cancel` closes it.
pub fn run(job: &Job, cancel: &AtomicBool) -> Result<Outcome, String> {
    let fail = |e: std::io::Error| format!("The browser window failed: {e}");
    let mut child = spawn(job, Stdio::piped()).map_err(fail)?;
    while child.try_wait().map_err(fail)?.is_none() {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Outcome::default());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut out = String::new();
    child.stdout.take().expect("stdout is piped").read_to_string(&mut out).map_err(fail)?;
    serde_json::from_str(&out)
        .map_err(|_| "The browser window couldn't start. Is the Microsoft Edge WebView2 Runtime installed?".into())
}

// ---------- Browser process ----------

pub fn host_in(url: &str, domains: &[&str]) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#', '\\']).next().unwrap_or("").to_ascii_lowercase();
    // A user@ or :port prefix leaves characters no trusted name ends with, so those fail too.
    !host.contains('@') && domains.iter().any(|d| host == *d || host.strip_suffix(d).is_some_and(|h| h.ends_with('.')))
}

const ROBLOX: &str = "https://www.roblox.com";

fn trusted(url: &str) -> bool {
    url == "about:blank" || host_in(url, &["roblox.com", "arkoselabs.com", "funcaptcha.com"])
}

/// Only the session cookie goes: the rest of the profile makes the next login look like a returning
/// device. Never use Roblox's own logout, which would kill the cookie just captured.
fn clear_session(web: &WebView) {
    // Not wry's delete_cookie: it drops the domain's leading dot, so it never matches Roblox's cookies.
    // SAFETY: plain COM calls on the thread that owns the webview.
    let cleared = unsafe {
        web.controller().CoreWebView2().and_then(|c| c.cast::<ICoreWebView2_2>()).and_then(|c| c.CookieManager()).and_then(|m| {
            let (domain, path) = (HSTRING::from(".roblox.com"), HSTRING::from("/"));
            m.DeleteCookiesWithDomainAndPath(&HSTRING::from("RBXSessionTracker"), &domain, &path)?;
            m.DeleteCookiesWithDomainAndPath(&HSTRING::from(COOKIE), &domain, &path)
        })
    };
    // The deletion lands a moment later; leaving before it does would keep the login.
    let start = Instant::now();
    while cleared.is_ok() && captured(web).is_some() && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn set_session(web: &WebView, value: &str) -> wry::Result<()> {
    // Two dots because wry drops one; with none the cookie never reaches www.roblox.com.
    let cookie = Cookie::build((COOKIE, value)).domain("..roblox.com").path("/").secure(true).http_only(true).build();
    web.set_cookie(&cookie)
}

fn captured(web: &WebView) -> Option<String> {
    let all = web.cookies_for_url(ROBLOX).ok()?;
    all.into_iter().find(|c| c.name() == COOKIE && !c.value().is_empty()).map(|c| c.value().to_owned())
}

/// Brings over what makes Roblox recognise this browser from the older Alt Manager's profile, once.
/// The rest of that profile is cache.
fn adopt_profile(old: &Path, new: &Path) -> std::io::Result<()> {
    fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let to = to.join(e.file_name());
            if e.file_type()?.is_dir() { copy_dir(&e.path(), &to)? } else { std::fs::copy(e.path(), to).map(drop)? }
        }
        Ok(())
    }
    let done = new.join("from-alt-manager");
    let (old, new) = (old.join("EBWebView"), new.join("EBWebView"));
    if done.exists() || !old.exists() {
        return Ok(());
    }
    // The cookies only open with the key in Local State, so it's both or neither.
    const COOKIES: &str = "Default/Network/Cookies";
    let (cookies, key) = (std::fs::read(old.join(COOKIES))?, std::fs::read(old.join("Local State"))?);
    std::fs::create_dir_all(new.join("Default/Network"))?;
    std::fs::write(new.join(COOKIES), cookies)?;
    std::fs::write(new.join("Local State"), key)?;
    for d in ["Default/Local Storage", "Default/IndexedDB"] {
        if !new.join(d).exists() {
            let _ = copy_dir(&old.join(d), &new.join(d)); // helpful, but the cookies are what matters
        }
    }
    std::fs::write(done, "")
}

enum Msg {
    Page(String),
    Open(String),
    Title(String),
}

pub fn child() {
    let mut input = vec![];
    std::io::stdin().read_to_end(&mut input).expect("read job");
    let mut job: Job = serde_json::from_slice(&input).expect("parse job");
    drop(input);

    let url = match &job.kind {
        Kind::Login => "https://www.roblox.com/login".to_owned(),
        Kind::Signup { .. } => "https://www.roblox.com/CreateAccount".into(),
        Kind::Browse => "https://www.roblox.com/home".into(),
        Kind::Join { group_id, .. } => format!("https://www.roblox.com/communities/{group_id}/about"),
    };
    let browsing = matches!(job.kind, Kind::Browse);

    let events = EventLoopBuilder::<Msg>::with_user_event().build();
    let size = if browsing { LogicalSize::new(1200.0, 820.0) } else { LogicalSize::new(560.0, 780.0) };
    let window = WindowBuilder::new()
        .with_title(&job.title)
        .with_inner_size(size)
        // The puzzle iframe never paints in a tiny window.
        .with_min_inner_size(LogicalSize::new(480.0, 640.0))
        .with_window_icon(Icon::from_resource(1, None).ok())
        .build(&events)
        .expect("create window");

    let profile = |app: std::path::PathBuf| {
        let dir = app.join("WebView2");
        if job.profile.is_empty() { dir } else { dir.join("profiles").join(&job.profile) }
    };
    let dir = profile(data_dir());
    // Fails while Alt Manager has that browser open; the next window tries again.
    let _ = adopt_profile(&profile(data_dir().with_file_name("AltManager")), &dir);
    // These keep Roblox's verification puzzle working: WebGL even on blocklisted GPUs, VMs and
    // remote desktop, and unpartitioned storage for its cross-site iframe.
    let mut args = String::from(
        "--ignore-gpu-blocklist --enable-webgl --use-angle=d3d11 --enable-gpu-rasterization \
         --enable-unsafe-swiftshader --disable-features=ThirdPartyStoragePartitioning,BlockThirdPartyCookies --lang=en-US",
    );
    let proxy = parse_proxy(&job.proxy);
    if let Some(p) = &proxy {
        args += &format!(" --proxy-server={}://{}:{}", p.scheme, p.host, p.port);
    }

    let mut context = WebContext::new(Some(dir));
    let (popup, titles) = (events.create_proxy(), events.create_proxy());
    let web = WebViewBuilder::new_with_web_context(&mut context)
        .with_additional_browser_args(args)
        .with_initialization_script(include_str!("../assets/no_passkeys.js"))
        .with_navigation_handler(|url| trusted(&url))
        // Pop-ups open in this window, so they get the same rules.
        .with_new_window_req_handler(move |url, _| {
            let _ = popup.send_event(Msg::Open(url));
            NewWindowResponse::Deny
        })
        .with_document_title_changed_handler(move |t| {
            let _ = titles.send_event(Msg::Title(t));
        })
        .build(&window)
        .expect("create webview");
    configure(&web, proxy.and_then(|p| p.login));

    clear_session(&web);
    if !job.cookie.is_empty() {
        set_session(&web, &std::mem::take(&mut job.cookie)).expect("set session cookie");
    }
    web.load_url(&url).expect("open page");

    let joined = Arc::new(AtomicBool::new(false));
    if let Kind::Join { user_id, group_id } = job.kind {
        let joined = joined.clone();
        std::thread::spawn(move || {
            let api = Api::new(Box::new(|_, _| {}));
            while api.in_group(user_id, group_id) != Some(true) {
                std::thread::sleep(Duration::from_secs(2));
            }
            joined.store(true, Ordering::Relaxed);
        });
    }

    let mut flow = Flow { job, url, retry_at: None, retries: 0, blank_since: None, codes: 0, last_code: None, renames: 0 };
    let proxy = events.create_proxy();
    let tick = Duration::from_millis(1500);
    let mut next = Instant::now() + tick;
    let mut done = false;

    events.run(move |event, _, control| {
        let mut end = None;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => end = Some(End::Closed),
            Event::UserEvent(Msg::Open(url)) if trusted(&url) => {
                let _ = web.load_url(&url);
            }
            Event::UserEvent(Msg::Title(t)) if browsing => {
                window.set_title(&format!("{t} — {}", flow.job.title));
            }
            Event::UserEvent(Msg::Page(state)) if !done => {
                let (note, result) = flow.on_page(&state, &web);
                if let Some(n) = note {
                    window.set_title(&format!("{n} — {}", flow.job.title));
                }
                end = result;
            }
            _ => {}
        }

        if !done && !browsing && Instant::now() >= next {
            next = Instant::now() + tick;
            if joined.load(Ordering::Relaxed) {
                end = Some(End::Joined);
            } else if !matches!(flow.job.kind, Kind::Join { .. })
                && let Some(cookie) = captured(&web)
            {
                flow.job.cookie = cookie;
                end = Some(End::SignedIn);
            } else if let Some(script) = flow.script(&web) {
                let proxy = proxy.clone();
                let _ = web.evaluate_script_with_callback(&script, move |json| {
                    let _ = proxy.send_event(Msg::Page(serde_json::from_str(&json).unwrap_or_default()));
                });
            }
        }

        if let (Some(end), false) = (end, done) {
            done = true;
            let signed_in = end == End::SignedIn;
            let outcome = Outcome {
                end,
                cookie: if signed_in { std::mem::take(&mut flow.job.cookie) } else { String::new() },
                username: flow.job.username.clone(),
            };
            clear_session(&web);
            let _ = std::io::stdout().write_all(&serde_json::to_vec(&outcome).expect("plain data"));
        }
        *control = match (done, browsing) {
            (true, _) => ControlFlow::Exit,
            (_, true) => ControlFlow::Wait,
            _ => ControlFlow::WaitUntil(next),
        };
    });
}

/// Settings wry doesn't expose: no tracking prevention (it breaks the puzzle) and proxy logins.
fn configure(web: &WebView, login: Option<(String, String)>) {
    // SAFETY: plain COM calls on the thread that owns the webview.
    unsafe {
        let Ok(core) = web.controller().CoreWebView2() else { return };
        if let Ok(p) = core.cast::<ICoreWebView2_13>().and_then(|c| c.Profile()).and_then(|p| p.cast::<ICoreWebView2Profile3>()) {
            let _ = p.SetPreferredTrackingPreventionLevel(COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE);
        }
        if let (Some((user, pass)), Ok(core)) = (login, core.cast::<ICoreWebView2_10>()) {
            let handler = BasicAuthenticationRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(r) = args.and_then(|a| a.Response().ok()) {
                    r.SetUserName(&HSTRING::from(&user))?;
                    r.SetPassword(&HSTRING::from(&pass))?;
                }
                Ok(())
            }));
            let _ = core.add_BasicAuthenticationRequested(&handler, &mut 0);
        }
    }
}

/// What the page is up to, carried between ticks.
struct Flow {
    job: Job,
    url: String,
    retry_at: Option<Instant>,
    retries: u32,
    blank_since: Option<Instant>,
    codes: u32,
    last_code: Option<Instant>,
    renames: u32,
}

impl Flow {
    /// The script to run this tick. Credentials are only ever handed to a Roblox page.
    fn script(&mut self, web: &WebView) -> Option<String> {
        if let Some(at) = self.retry_at {
            if Instant::now() >= at {
                self.retry_at = None;
                self.blank_since = None;
                let _ = web.load_url(&self.url);
            }
            return None;
        }
        let page = web.url().ok()?;
        if !host_in(&page, &["roblox.com"]) {
            return None;
        }
        let arg = |v: serde_json::Value| v.to_string();
        Some(match &self.job.kind {
            Kind::Login => {
                let on_form = page.split(['?', '#']).next().is_some_and(|p| p.to_ascii_lowercase().ends_with("/login"));
                let pass = if on_form { self.job.password.as_str() } else { "" };
                format!("{}({}, {})", include_str!("../assets/login.js").trim_end(), arg(self.job.username.as_str().into()), arg(pass.into()))
            }
            Kind::Signup { month, day, year, gender } => {
                const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
                let data = serde_json::json!({
                    "username": self.job.username, "password": self.job.password,
                    "monthName": MONTHS[(*month as usize).clamp(1, 12) - 1], "day": day, "year": year, "gender": gender,
                });
                format!("{}({data})", include_str!("../assets/signup.js").trim_end())
            }
            Kind::Join { .. } => format!("{}()", include_str!("../assets/join.js").trim_end()),
            Kind::Browse => return None,
        })
    }

    /// (note for the title bar, how it ended)
    fn on_page(&mut self, state: &str, web: &WebView) -> (Option<String>, Option<End>) {
        let note = |s: &str| (Some(s.to_owned()), None);
        if state != "blank" {
            self.blank_since = None;
        }
        match state {
            "429" => self.back_off("Roblox is rate-limiting logins"),
            "blank" => {
                // A throttled page often "loads" but never renders anything.
                let since = *self.blank_since.get_or_insert_with(Instant::now);
                if since.elapsed() > Duration::from_secs(12) { self.back_off("The page came up blank") } else { (None, None) }
            }
            "wrong" => (None, Some(End::WrongPassword)),
            "code" => {
                let ready = self.last_code.is_none_or(|t| t.elapsed() > Duration::from_secs(6));
                match totp(&self.job.totp, chrono::Utc::now().timestamp()) {
                    Some(code) if self.codes < 3 && ready => {
                        self.codes += 1;
                        self.last_code = Some(Instant::now());
                        let _ = web.evaluate_script(&format!("{}(\"{code}\")", include_str!("../assets/totp.js").trim_end()));
                        note("Entering your 2-step code")
                    }
                    Some(_) if self.codes < 3 => (None, None),
                    _ => note("Finish verification here"),
                }
            }
            "form" if !self.job.password.is_empty() => note("Signing in — solve the puzzle if it appears"),
            "form" => note("Log in here"),
            "pending" => (None, Some(End::Pending)),
            "refused" => (None, Some(End::Refused)),
            "pressed" => note("Joining — solve the puzzle if it appears"),
            "captcha" => note("Solve the puzzle to finish"),
            "verify" => note("Enter the verification code here"),
            "bad-username" if self.renames < 15 => {
                self.renames += 1;
                self.job.username = crate::ops::random_username();
                note("That username was refused — trying another")
            }
            "bad-username" => note("Pick a username Roblox accepts"),
            "submitted" | "filling-user" | "filling-pass" => note("Filling in the form"),
            _ => (None, None),
        }
    }

    /// Hammering Roblox only extends the limit: wait 30s, 60s, 120s, then 240s.
    fn back_off(&mut self, why: &str) -> (Option<String>, Option<End>) {
        let wait = (30 << self.retries.min(3)).min(240);
        self.retries += 1;
        self.retry_at = Some(Instant::now() + Duration::from_secs(wait));
        (Some(format!("{why}. Trying again in {wait}s")), None)
    }
}

impl Job {
    pub fn browse(title: String, s: &Session) -> Job {
        Job {
            kind: Kind::Browse,
            title,
            username: String::new(),
            password: String::new(),
            totp: String::new(),
            cookie: s.cookie.clone(),
            proxy: s.proxy.clone(),
            profile: s.id.map(|i| i.to_string()).unwrap_or_default(),
        }
    }

    pub fn login(username: &str, password: &str, totp: &str) -> Job {
        Job {
            kind: Kind::Login,
            title: if username.is_empty() { "Roblox login".into() } else { format!("Log in: {username}") },
            username: username.into(),
            password: password.into(),
            totp: totp.into(),
            cookie: String::new(),
            proxy: String::new(),
            profile: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the WebView2 runtime, like the app. The cookie is a fake and no page is opened.
    #[test]
    fn session_reaches_www_and_can_be_cleared() {
        use tao::platform::windows::EventLoopBuilderExtWindows;
        let dir = std::env::temp_dir().join(format!("method-session-{}", uuid::Uuid::new_v4()));
        let events = EventLoopBuilder::<()>::with_user_event().with_any_thread(true).build();
        let window = WindowBuilder::new().with_visible(false).build(&events).unwrap();
        let mut context = WebContext::new(Some(dir.clone()));
        let web = WebViewBuilder::new_with_web_context(&mut context).build(&window).unwrap();

        set_session(&web, "_|WARNING:-fake|_ABC").unwrap();
        let sent = captured(&web);
        // The way Roblox itself sets it, after a login.
        web.set_cookie(&Cookie::build((COOKIE, "from-roblox")).domain("..roblox.com").path("/").secure(true).build()).unwrap();
        clear_session(&web);
        let left = captured(&web);
        drop((web, context, window));
        let _ = std::fs::remove_dir_all(&dir); // the browser may still be letting go of it
        assert_eq!((sent.as_deref(), left), (Some("_|WARNING:-fake|_ABC"), None));
    }

    #[test]
    fn adopts_an_old_profile_once() {
        let dir = std::env::temp_dir().join(format!("method-profile-{}", uuid::Uuid::new_v4()));
        let (old, new) = (dir.join("old"), dir.join("new"));
        let put = |p: &Path, s: &str| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, s).unwrap();
        };
        let cookies = new.join("EBWebView/Default/Network/Cookies");
        adopt_profile(&old, &new).unwrap();
        assert!(!new.exists(), "nothing to adopt");

        put(&old.join("EBWebView/Default/Network/Cookies"), "old");
        assert!(adopt_profile(&old, &new).is_err() && !cookies.exists(), "no cookies without their key");
        put(&old.join("EBWebView/Local State"), "key");
        put(&old.join("EBWebView/Default/Local Storage/leveldb/1.log"), "x");
        put(&old.join("EBWebView/Default/Cache/big"), "x");
        put(&cookies, "from 2.4.1");
        adopt_profile(&old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&cookies).unwrap(), "old");
        assert!(new.join("EBWebView/Local State").exists() && new.join("EBWebView/Default/Local Storage/leveldb/1.log").exists());
        assert!(!new.join("EBWebView/Default/Cache").exists());

        put(&cookies, "newer");
        adopt_profile(&old, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&cookies).unwrap(), "newer");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_real_roblox_hosts_are_trusted() {
        for ok in ["https://www.roblox.com/login", "https://roblox.com", "https://client-api.arkoselabs.com/x"] {
            assert!(trusted(ok), "{ok}");
        }
        for bad in [
            "http://www.roblox.com/", "https://roblox.com.evil.com/", "https://evilroblox.com/", "https://roblox.com:8443/",
            "https://roblox.com@evil.com/", "https://evil.com/?roblox.com", "https://evil.com\\.roblox.com/", "javascript:1",
        ] {
            assert!(!trusted(bad), "{bad}");
        }
        assert!(!host_in("https://x.arkoselabs.com/", &["roblox.com"]));
    }
}

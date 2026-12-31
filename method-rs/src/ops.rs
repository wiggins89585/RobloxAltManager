//! App state and everything that acts on it. The UI, scheduler and local API all go through here.
//!
//! Rule: never hold the state lock across a network call, a browser window or a sleep.
use crate::input;
use crate::launch::{self, Speed, Target};
use crate::memory;
use crate::model::*;
use crate::roblox::{Game, self, Api, Check, Server, Session, totp};
use crate::update::{self, Update};
use crate::vault::{OpenError, Secret, Vault};
use crate::web::{self, End, Job, Kind};
use chrono::{DateTime, Local, Utc};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Default)]
pub struct Panel {
    pub game: String,
    pub job_id: String,
    pub access_code: String,
    pub link_code: String,
    /// Shows the three fields above.
    pub server_fields: bool,
    pub stagger: u32,
}

pub struct Client {
    pub pid: u32,
    pub id: Uuid,
    pub started: DateTime<Utc>,
    target: Target,
    /// Closed on purpose, so auto-rejoin leaves it alone.
    closing: bool,
    window_seen: Option<Instant>,
    placements: u8,
    bounds: Option<Bounds>,
    speed: Speed,
    borderless: bool,
    /// Processor time at the last look.
    cpu_time: Option<(u64, Instant)>,
    /// (% of the whole processor, MB) every 2 seconds, newest last.
    pub usage: VecDeque<(f32, f32)>,
}

impl Client {
    pub fn place(&self) -> i64 {
        self.target.place_id
    }
}

/// How often one account's client has closed by itself.
#[derive(Default)]
struct Crashes {
    count: u32,
    since: Option<Instant>,
    paused_until: Option<Instant>,
}

#[derive(PartialEq, Debug)]
enum Verdict {
    Rejoin,
    /// Too many: this crash starts a pause.
    Pause,
    Paused,
}

impl Crashes {
    /// Allows `max` rejoins in `window` minutes, then none for `cooldown` minutes.
    fn crashed(&mut self, now: Instant, max: u32, window: u32, cooldown: u32) -> Verdict {
        let minutes = |m: u32| Duration::from_secs(60 * u64::from(m));
        if self.paused_until.is_some_and(|t| now < t) {
            return Verdict::Paused;
        }
        if self.since.is_none_or(|s| now - s > minutes(window)) {
            *self = Crashes { count: 0, since: Some(now), paused_until: None };
        }
        if self.count >= max {
            *self = Crashes { paused_until: Some(now + minutes(cooldown)), ..Default::default() };
            return Verdict::Pause;
        }
        self.count += 1;
        Verdict::Rejoin
    }
}

/// How many clients to close, and how many to launch, to stay within `max` (0 = no limit).
fn fit(max: usize, running: usize, closable: usize, launching: usize, close: bool) -> (usize, usize) {
    if max == 0 {
        return (0, launching);
    }
    let closing = if close { (running + launching).saturating_sub(max).min(closable) } else { 0 };
    (closing, launching.min(max.saturating_sub(running - closing)))
}

/// A payout that has been checked with Roblox and waits for the user's yes.
pub struct Payout {
    pub payer: Uuid,
    pub group: i64,
    pub amount: i64,
    pub ids: Vec<Uuid>,
    pub skipped: Vec<String>,
    pub funds: Option<i64>,
}

pub struct LogEntry {
    pub time: DateTime<Local>,
    pub warn: bool,
    pub text: String,
}

pub struct Avatar {
    pub size: [usize; 2],
    pub rgba: Vec<u8>,
}

/// When each tool last ran.
struct Timers {
    trim: Instant,
    afk: Instant,
    clean: Option<Instant>,
    minimized: bool,
}

/// Something a dialog is waiting on.
const CHECKING: &str = "Checking accounts";

pub type Loading<T> = Option<Result<T, String>>;

/// The username checker.
#[derive(Default)]
pub struct Names {
    pub free: Vec<String>,
    pub checked: usize,
    pub running: bool,
    pub error: String,
    /// Changes on every start and stop, which is how older workers know to quit.
    run: u64,
}

impl Names {
    pub fn stop(&mut self) {
        self.run += 1;
        self.running = false;
        self.error.clear();
    }
}

pub struct State {
    pub vault: Vault,
    pub settings: Settings,
    pub panel: Panel,
    /// What the buttons act on: the highlighted rows, always including the checkmarked ones.
    pub selected: HashSet<Uuid>,
    /// Rows that stay selected while others are clicked.
    pub checked: HashSet<Uuid>,
    /// Roblox user id → (presence type, location).
    pub presence: HashMap<i64, (i64, String)>,
    pub launch_text: HashMap<Uuid, String>,
    pub clients: Vec<Client>,
    /// Decoded headshots waiting for the UI to upload them.
    pub avatars: Vec<(i64, Avatar)>,
    pub status: String,
    pub job: Option<String>,
    pub launching: bool,
    pub locked: bool,
    pub log: VecDeque<LogEntry>,
    pub unread: usize,
    /// Reports for the UI to show as dialogs.
    pub messages: Vec<String>,
    pub outfits: Loading<Vec<(i64, String)>>,
    pub servers: Loading<(Vec<Server>, String)>,
    pub games: Loading<Vec<(String, Vec<Game>)>>,
    /// What `games` is for, so a slow answer to an older search is dropped.
    games_for: String,
    /// Decoded game pictures by place id, waiting for the UI.
    pub game_icons: Vec<(i64, Avatar)>,
    pub names: Names,
    /// Roblox logins read from a browser's password file, waiting for the UI to ask which to use.
    pub passwords: Option<Vec<(String, String)>>,
    pub funds: String,
    pub payout: Option<Payout>,
    /// A new version to ask the user about.
    pub update: Option<Update>,
    pub api_error: Option<String>,
    /// The Discord profile's state, for the Client tools page.
    pub discord: String,
    /// When the Monitor page last asked for pictures.
    pub watching: Option<Instant>,
    /// New pictures for it by process id; None if there's nothing to show.
    pub pictures: Vec<(u32, Option<Avatar>)>,
    /// (title, text, colour) waiting to go to the Discord webhook.
    alerts: Vec<(String, String, u32)>,
    crashes: HashMap<Uuid, Crashes>,
}

impl State {
    pub fn label(&self, id: Uuid) -> String {
        self.vault.get(id).map(|a| self.mask(a.label())).unwrap_or_default()
    }

    /// Streamer mode hides everything but the first letter.
    pub fn mask(&self, name: &str) -> String {
        match name.chars().next() {
            Some(c) if self.settings.streamer_mode => format!("{c}{}", "•".repeat(name.chars().count().max(4) - 1)),
            _ => name.into(),
        }
    }

    /// Custom groups first, then any others accounts are in.
    pub fn groups(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for g in self.settings.custom_groups.iter().chain(self.vault.accounts().iter().map(|a| &a.group)) {
            if !out.iter().any(|o| same(o, g)) {
                out.push(g.clone());
            }
        }
        out
    }

    pub fn in_group(&self, group: &str) -> Vec<Uuid> {
        self.vault.accounts().iter().filter(|a| group.is_empty() || same(&a.group, group)).map(|a| a.id).collect()
    }

    pub fn log(&mut self, warn: bool, text: String) {
        use std::io::Write;
        let time = Local::now();
        let level = if warn { "Warn" } else { "Info" };
        if let Ok(mut f) = std::fs::File::options().create(true).append(true).open(data_dir().join("activity.log")) {
            let _ = writeln!(f, "{} [{level}] {text}", time.format("%Y-%m-%d %H:%M:%S"));
        }
        self.log.push_front(LogEntry { time, warn, text });
        self.log.truncate(300);
        self.unread += 1;
    }

    /// Queues a Discord webhook alert, if the user set one up and wants this kind.
    fn alert(&mut self, wanted: fn(&Tools) -> bool, title: &str, text: String, color: u32) {
        if wanted(&self.settings.tools) && !self.settings.tools.webhook_url.trim().is_empty() {
            self.alerts.push((title.into(), text, color));
        }
    }

    /// Marks a login as expired, with an alert the first time.
    fn expire(&mut self, id: Uuid) {
        let Some(a) = self.vault.get_mut(id) else { return };
        if std::mem::replace(&mut a.status, Status::Expired) != Status::Expired {
            let text = format!("{} needs to log in again.", self.label(id));
            self.alert(|t| t.webhook_on_expired, "Login expired", text, 0xF0B232);
        }
    }

    pub fn save(&mut self) {
        if let Err(e) = self.vault.save() {
            self.status = e.clone();
            self.messages.push(e);
        }
    }

    fn history(&mut self, place_id: i64) -> &mut GameHistory {
        let all = &mut self.settings.game_history;
        let i = all.iter().position(|g| g.place_id == place_id).unwrap_or_else(|| {
            all.push(GameHistory { place_id, ..Default::default() });
            all.len() - 1
        });
        &mut all[i]
    }

    fn recent_games(&self) -> Vec<Game> {
        let game = |g: &GameHistory| Game {
            place: g.place_id,
            name: if g.name.is_empty() { format!("Place {}", g.place_id) } else { g.name.clone() },
            playing: 0,
            liked: None,
            last_played: Some(g.last_played),
        };
        self.settings.game_history.iter().map(game).collect()
    }

    pub fn close_client(&mut self, pid: u32) {
        if let Some(c) = self.clients.iter_mut().find(|c| c.pid == pid) {
            c.closing = true;
            launch::kill(pid);
        }
    }

    pub fn close_all(&mut self) {
        for pid in self.clients.iter().map(|c| c.pid).collect::<Vec<_>>() {
            self.close_client(pid);
        }
        self.status = "Closed every client.".into();
    }

    fn record_play(&mut self, c: &Client) {
        let username = self.vault.get(c.id).map(|a| a.username.clone()).unwrap_or_default();
        let game = self.history(c.target.place_id);
        let i = game.plays.iter().position(|p| p.account_id == c.id).unwrap_or_else(|| {
            game.plays.push(Play { account_id: c.id, ..Default::default() });
            game.plays.len() - 1
        });
        let p = &mut game.plays[i];
        p.username = username;
        p.seconds += (Utc::now() - c.started).as_seconds_f64().max(0.0);
        p.sessions += 1;
        p.last_played = Utc::now();
    }

    /// Credits clients still open when the manager closes, and gives them their speed back.
    pub fn shut_down(&mut self) {
        for c in std::mem::take(&mut self.clients) {
            self.record_play(&c);
            if let Some(h) = launch::main_window(c.pid).filter(|_| c.borderless) {
                launch::set_borderless(h, false); // or nothing could move the window any more
            }
            if c.speed == Speed::Idle {
                launch::set_speed(c.pid, launch::wanted_speed(false, self.settings.optimize_client, false));
            }
        }
        self.settings.save();
    }
}

pub fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

pub struct Core {
    state: Mutex<State>,
    pub api: Api,
    pub ctx: eframe::egui::Context,
    pub cancel_job: AtomicBool,
    pub cancel_launch: AtomicBool,
    pub multi: Arc<AtomicBool>,
    /// Unix seconds of the last key press or click, for auto-lock.
    pub last_input: AtomicU32,
    /// Held from starting a client until its process is claimed, so each PID goes to the right account.
    launching: Mutex<()>,
    pub server: crate::server::Handle,
}

pub fn now_secs() -> u32 {
    Utc::now().timestamp() as u32
}

impl Core {
    pub fn new(vault: Vault, settings: Settings, multi: Arc<AtomicBool>, ctx: eframe::egui::Context) -> Arc<Core> {
        let state = State {
            vault,
            settings,
            panel: Panel { stagger: 5, ..Default::default() },
            selected: HashSet::new(),
            checked: HashSet::new(),
            presence: HashMap::new(),
            launch_text: HashMap::new(),
            clients: vec![],
            avatars: vec![],
            status: String::new(),
            job: None,
            launching: false,
            locked: false,
            log: VecDeque::new(),
            unread: 0,
            messages: vec![],
            outfits: None,
            servers: None,
            games: None,
            games_for: String::new(),
            game_icons: vec![],
            names: Names::default(),
            passwords: None,
            funds: String::new(),
            payout: None,
            update: None,
            api_error: None,
            discord: String::new(),
            watching: None,
            pictures: vec![],
            alerts: vec![],
            crashes: HashMap::new(),
        };
        let core = Arc::new_cyclic(|me: &std::sync::Weak<Core>| {
            let me = me.clone();
            let save_cookie = move |id, cookie: &str| {
                let Some(core) = me.upgrade() else { return };
                let mut st = core.lock();
                if st.vault.set_secret(id, Secret::Cookie, cookie).is_ok() {
                    st.save();
                }
            };
            Core {
                state: Mutex::new(state),
                api: Api::new(Box::new(save_cookie)),
                ctx,
                cancel_job: AtomicBool::new(false),
                cancel_launch: AtomicBool::new(false),
                multi,
                last_input: AtomicU32::new(now_secs()),
                launching: Mutex::new(()),
                server: Default::default(),
            }
        });
        core.apply_server_settings();
        if core.lock().settings.auto_update_enabled {
            core.check_update(false);
        }
        let c = core.clone();
        std::thread::spawn(move || c.ticker());
        input::start(core.clone());
        crate::discord::start(core.clone());
        let c = core.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3)); // time to notice whether several clients can run
            let name = c.lock().settings.tools.startup_setup.clone();
            if !name.is_empty() {
                c.run_setup(&name);
            }
        });
        let c = core.clone();
        std::thread::spawn(move || {
            let ids: Vec<i64> = c.lock().vault.accounts().iter().map(|a| a.user_id).collect();
            c.load_avatars(ids);
        });
        let c = core.clone();
        std::thread::spawn(move || c.refresh_stale_info());
        if core.lock().settings.auto_validate_on_startup {
            core.check(core.all());
        }
        core
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn say(&self, text: impl Into<String>) {
        self.lock().status = text.into();
        self.ctx.request_repaint();
    }

    pub fn all(&self) -> Vec<Uuid> {
        self.lock().in_group("")
    }

    pub fn session(&self, id: Uuid) -> Option<Session> {
        let st = self.lock();
        let a = st.vault.get(id)?;
        Some(Session { id: Some(id), cookie: st.vault.secret(a, Secret::Cookie)?, proxy: a.proxy.clone() })
    }

    // ---------- Jobs ----------

    /// Runs one long task at a time in the background, with a Cancel button in the UI.
    pub fn job(self: &Arc<Self>, name: &str, f: impl FnOnce(&Core) + Send + 'static) {
        let mut st = self.lock();
        if let Some(j) = &st.job {
            st.status = format!("Still busy: {j}. Wait for it, or cancel it first.");
            return;
        }
        st.job = Some(name.into());
        drop(st);
        self.cancel_job.store(false, Relaxed);
        let core = self.clone();
        std::thread::spawn(move || {
            f(&core);
            let mut st = core.lock();
            st.job = None;
            st.save();
            core.ctx.request_repaint();
        });
    }

    fn cancelled(&self) -> bool {
        self.cancel_job.load(Relaxed)
    }

    /// Sleeps in slices so Cancel is felt at once. False if cancelled.
    fn pause(flag: &AtomicBool, time: Duration) -> bool {
        let end = Instant::now() + time;
        while Instant::now() < end && !flag.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(50).min(end - Instant::now().min(end)));
        }
        !flag.load(Relaxed)
    }

    /// Does `f` for each account, showing progress and reporting whatever failed.
    fn each(&self, what: &str, ids: &[Uuid], gap_ms: u64, mut f: impl FnMut(&Account, &mut Session) -> Result<(), String>) {
        let (mut ok, mut failed) = (0, vec![]);
        for (i, &id) in ids.iter().enumerate() {
            if self.cancelled() || (i > 0 && !Self::pause(&self.cancel_job, Duration::from_millis(gap_ms))) {
                failed.push(format!("{} not reached (cancelled)", ids.len() - i));
                break;
            }
            let Some(a) = self.lock().vault.get(id).cloned() else { continue };
            let label = self.lock().label(id);
            self.say(format!("{what} {}/{}: {label}…", i + 1, ids.len()));
            let r = self.session(id).ok_or_else(|| "saved login can't be read".into()).and_then(|mut s| f(&a, &mut s));
            match r {
                Ok(()) => ok += 1,
                Err(e) => failed.push(format!("{label}: {e}")),
            }
        }
        self.report(what, ok, ids.len(), failed);
    }

    fn report(&self, what: &str, ok: usize, total: usize, failed: Vec<String>) {
        let mut st = self.lock();
        st.status = format!("{what}: {ok} of {total} done.");
        let line = st.status.clone();
        st.log(!failed.is_empty(), std::iter::once(&line).chain(&failed).map(String::as_str).collect::<Vec<_>>().join(" "));
        if !failed.is_empty() {
            st.messages.push(format!("{line}\n\n{}", failed.join("\n")));
        }
        self.ctx.request_repaint();
    }

    // ---------- Checking accounts ----------

    pub fn check(self: &Arc<Self>, ids: Vec<Uuid>) {
        self.job(CHECKING, move |c| {
            let mut count: HashMap<&str, usize> = HashMap::new();
            for (i, &id) in ids.iter().enumerate() {
                if i > 0 && !Self::pause(&c.cancel_job, Duration::from_millis(250)) {
                    break;
                }
                c.say(format!("Checking {}/{}…", i + 1, ids.len()));
                let Some(mut s) = c.session(id) else { continue };
                *count.entry(c.check_one(id, &mut s)).or_default() += 1;
            }
            let n = |k| count.get(k).copied().unwrap_or(0);
            let text = format!("Checked: {} valid, {} expired, {} banned, {} failed.", n("valid"), n("expired"), n("banned"), n("failed"));
            let mut st = c.lock();
            st.log(n("expired") + n("banned") + n("failed") > 0, text);
            st.status.clear();
        });
    }

    fn check_one(&self, id: Uuid, s: &mut Session) -> &'static str {
        let found = self.api.check(s);
        let ban = if matches!(found, Check::Banned) { self.api.ban_info(s) } else { (false, None) };
        let mut st = self.lock();
        let Some(a) = st.vault.get_mut(id) else { return "failed" };
        if matches!(found, Check::Error) {
            // A network problem says nothing about the account, so keep any ban details.
            a.status = Status::Error;
            return "failed";
        }
        a.last_validated = Some(Utc::now());
        (a.ban_checked, a.ban_ends) = ban;
        let text = match found {
            Check::Valid(u) => {
                (a.username, a.display_name, a.status) = (u.name, u.display, Status::Valid);
                "valid"
            }
            Check::Banned => {
                a.status = Status::Banned;
                "banned"
            }
            _ => {
                st.expire(id);
                "expired"
            }
        };
        self.ctx.request_repaint();
        text
    }

    /// Looks up any ban not read yet, then moves or removes the permanent ones.
    pub fn sweep_banned(self: &Arc<Self>, remove: bool) {
        self.job("Checking bans", move |c| {
            let unread: Vec<Uuid> = {
                let st = c.lock();
                let unread = |a: &&Account| a.status == Status::Banned && !a.ban_checked;
                st.vault.accounts().iter().filter(unread).map(|a| a.id).collect()
            };
            for id in unread {
                if !Self::pause(&c.cancel_job, Duration::from_millis(250)) {
                    return;
                }
                if let Some(mut s) = c.session(id) {
                    c.check_one(id, &mut s);
                }
            }
            let mut st = c.lock();
            let before = st.vault.accounts().iter().filter(|a| a.perm_banned()).count();
            if remove {
                st.vault.accounts_mut().retain(|a| !a.perm_banned());
            } else {
                let group = st.groups().into_iter().find(|g| same(g, "Banned")).unwrap_or("Banned".into());
                st.vault.accounts_mut().iter_mut().filter(|a| a.perm_banned()).for_each(|a| a.group = group.clone());
            }
            let verb = if remove { "Removed" } else { "Moved to the Banned group:" };
            st.status = format!("{verb} {before} permanently banned account(s).");
        });
    }

    pub fn refresh_info(self: &Arc<Self>, ids: Vec<Uuid>) {
        self.job("Refreshing info", move |c| c.each("Refreshing info", &ids, 200, |a, s| c.fetch_info(a, s)));
    }

    fn fetch_info(&self, a: &Account, s: &mut Session) -> Result<(), String> {
        let (robux, premium) = (self.api.robux(s), self.api.premium(s, a.user_id));
        let created = a.created.or_else(|| self.api.created(a.user_id));
        let mut st = self.lock();
        let a = st.vault.get_mut(a.id).ok_or("removed")?;
        // A failed call keeps the last known value.
        a.robux = robux.or(a.robux);
        a.premium = premium.or(a.premium);
        a.created = created;
        if robux.is_none() && premium.is_none() {
            return Err("Roblox didn't answer (expired login?)".into());
        }
        a.info_updated = Some(Utc::now());
        self.ctx.request_repaint();
        Ok(())
    }

    fn refresh_stale_info(&self) {
        let cutoff = Utc::now() - chrono::TimeDelta::hours(1);
        let stale: Vec<Account> = {
            let st = self.lock();
            let stale = |a: &&Account| !matches!(a.status, Status::Banned | Status::Expired) && a.info_updated.is_none_or(|t| t < cutoff);
            st.vault.accounts().iter().filter(stale).cloned().collect()
        };
        for a in &stale {
            if let Some(mut s) = self.session(a.id) {
                let _ = self.fetch_info(a, &mut s);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if !stale.is_empty() {
            self.lock().save();
        }
    }

    /// Roblox leaves out headshots it's still rendering, so ask again for those a few times.
    fn load_avatars(&self, mut ids: Vec<i64>) {
        for _ in 0..4 {
            for (id, url) in self.api.headshots(&ids) {
                ids.retain(|&i| i != id);
                if let Some(a) = self.api.download(&url).and_then(|png| decode_png(&png)) {
                    self.lock().avatars.push((id, a));
                }
            }
            self.ctx.request_repaint();
            if ids.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1500));
        }
    }

    fn refresh_presence(&self) {
        let (ids, asker) = {
            let st = self.lock();
            let all = st.vault.accounts();
            let asker = all.iter().find(|a| a.status == Status::Valid).or(all.first()).map(|a| a.id);
            (all.iter().map(|a| a.user_id).collect::<Vec<_>>(), asker)
        };
        let Some(mut s) = asker.and_then(|id| self.session(id)) else { return };
        let found = self.api.presence(&mut s, &ids);
        self.lock().presence.extend(found);
        self.ctx.request_repaint();
    }

    // ---------- Adding accounts ----------

    pub fn import_cookies(self: &Arc<Self>, cookies: Vec<String>, group: String) {
        self.job("Importing cookies", move |c| {
            let (mut ok, mut failed) = (0, vec![]);
            for (i, cookie) in cookies.iter().enumerate() {
                if c.cancelled() {
                    break;
                }
                c.say(format!("Importing {}/{}…", i + 1, cookies.len()));
                match c.add(cookie, &group, None) {
                    Ok(()) => ok += 1,
                    Err(e) => failed.push(format!("Cookie {}: {e}", i + 1)),
                }
            }
            c.report("Import", ok, cookies.len(), failed);
        });
    }

    /// Checks a cookie with Roblox and stores it. `login` is the username and password, if known.
    fn add(&self, cookie: &str, group: &str, login: Option<(&str, &str)>) -> Result<(), String> {
        let mut s = Session { cookie: cookie.into(), ..Default::default() };
        let (user, status) = match self.api.check(&mut s) {
            Check::Valid(u) => (u, Status::Valid),
            Check::Expired => return Err("Roblox rejected the cookie".into()),
            Check::Error => return Err("couldn't reach Roblox to check it, try again".into()),
            // Banned accounts can't identify themselves, so look the name up instead.
            Check::Banned => {
                let user = login.and_then(|(name, _)| self.api.resolve_user(name));
                (user.ok_or("banned, and its username isn't known")?, Status::Banned)
            }
        };
        let ban = if status == Status::Banned { self.api.ban_info(&mut s) } else { (false, None) };

        let mut st = self.lock();
        let id = st.vault.upsert(user.id, &user.name, &user.display, group);
        st.vault.set_secret(id, Secret::Cookie, &s.cookie)?;
        if let Some((_, password)) = login.filter(|(_, p)| !p.is_empty()) {
            st.vault.set_secret(id, Secret::Password, password)?;
        }
        if let Some(a) = st.vault.get_mut(id) {
            a.status = status;
            (a.ban_checked, a.ban_ends) = ban;
        }
        st.save();
        drop(st);
        self.load_avatars(vec![user.id]);
        Ok(())
    }

    /// A plain login window; the user types everything.
    pub fn browser_login(self: &Arc<Self>, group: String) {
        self.job("Waiting for login", move |c| {
            let r = web::run(&Job::login("", "", ""), &c.cancel_job).and_then(|o| match o.end {
                End::SignedIn => c.add(&o.cookie, &group, None).map(|()| "Account added."),
                _ => Ok("Login window closed."),
            });
            match r {
                Ok(text) => c.say(text),
                Err(e) => {
                    let text = format!("The login wasn't saved: {e}.");
                    let mut st = c.lock();
                    st.log(true, text.clone());
                    st.messages.push(text);
                }
            }
        });
    }

    /// Logs in with each username and password; the user solves any puzzle. Closing a window skips that account.
    pub fn bulk_login(self: &Arc<Self>, logins: Vec<(String, String)>, group: String, delay: u32) {
        self.job("Bulk login", move |c| {
            let (mut ok, mut failed) = (0, vec![]);
            for (i, (user, pass)) in logins.iter().enumerate() {
                // Pacing keeps Roblox from rate-limiting the whole connection.
                if i > 0 && !Self::pause(&c.cancel_job, Duration::from_secs(delay.into())) {
                    failed.push(format!("{} not reached (cancelled)", logins.len() - i));
                    break;
                }
                c.say(format!("Logging in {}/{}: {}…", i + 1, logins.len(), c.lock().mask(user)));
                match c.log_in(user, pass, "", &group) {
                    Ok(()) => ok += 1,
                    Err(e) => failed.push(format!("{user}: {e}")),
                }
            }
            c.report("Bulk login", ok, logins.len(), failed);
        });
    }

    fn log_in(&self, user: &str, pass: &str, totp: &str, group: &str) -> Result<(), String> {
        let o = web::run(&Job::login(user, pass, totp), &self.cancel_job)?;
        match o.end {
            End::SignedIn => self.add(&o.cookie, group, Some((user, pass))),
            End::WrongPassword => Err("incorrect username or password".into()),
            _ => Err("window closed before login finished".into()),
        }
    }

    pub fn relogin(self: &Arc<Self>, ids: Vec<Uuid>) {
        self.job("Logging in again", move |c| {
            let (mut ok, mut failed) = (0, vec![]);
            for (i, &id) in ids.iter().enumerate() {
                if c.cancelled() {
                    failed.push(format!("{} not reached (cancelled)", ids.len() - i));
                    break;
                }
                let (label, user, group, pass, seed) = {
                    let st = c.lock();
                    let Some(a) = st.vault.get(id) else { continue };
                    let secret = |k| st.vault.secret(a, k).unwrap_or_default();
                    (st.label(id), a.username.clone(), a.group.clone(), secret(Secret::Password), secret(Secret::Totp))
                };
                c.say(format!("Logging in {}/{}: {label}…", i + 1, ids.len()));
                match c.log_in(&user, &pass, &seed, &group) {
                    Ok(()) => ok += 1,
                    Err(e) => failed.push(format!("{label}: {e}")),
                }
            }
            c.report("Log in again", ok, ids.len(), failed);
        });
    }

    /// Opens the sign-up page pre-filled for each account; the user solves the puzzle.
    pub fn create(self: &Arc<Self>, logins: Vec<(String, String)>, birthday: (u32, u32, i32), gender: String, group: String) {
        self.job("Creating accounts", move |c| {
            let (mut ok, mut failed) = (0, vec![]);
            for (i, (user, pass)) in logins.iter().enumerate() {
                if c.cancelled() {
                    break;
                }
                c.say(format!("Creating {}/{}: {user}…", i + 1, logins.len()));
                let (month, day, year) = birthday;
                let kind = Kind::Signup { month, day, year, gender: gender.clone() };
                let job = Job { kind, title: format!("Create account: {user}"), ..Job::login(user, pass, "") };
                let r = web::run(&job, &c.cancel_job).and_then(|o| match o.end {
                    End::SignedIn => c.add(&o.cookie, &group, Some((&o.username, pass))),
                    _ => Err("window closed before sign-up finished".into()),
                });
                match r {
                    Ok(()) => ok += 1,
                    Err(e) => failed.push(format!("{user}: {e}")),
                }
            }
            c.report("Create accounts", ok, logins.len(), failed);
        });
    }

    // ---------- Actions on accounts ----------

    /// Joins on the real page, where the user can solve Roblox's verification; the API refuses it.
    pub fn join_group(self: &Arc<Self>, ids: Vec<Uuid>, group_id: i64) {
        self.job("Joining group", move |c| {
            const ROUNDS: usize = 3;
            let (mut ok, mut failed, mut pending) = (0, vec![], ids.clone());
            for round in 1..=ROUNDS {
                let mut refused = vec![];
                for (i, &id) in pending.iter().enumerate() {
                    let Some(user_id) = c.lock().vault.get(id).map(|a| a.user_id) else { continue };
                    let label = c.lock().label(id);
                    c.say(format!("Joining group {}/{}: {label}…", i + 1, pending.len()));
                    let Some(s) = c.session(id) else {
                        failed.push(format!("{label}: saved login can't be read"));
                        continue;
                    };
                    let title = format!("Join group {group_id}: {label}");
                    let job = Job { kind: Kind::Join { user_id, group_id }, ..Job::browse(title, &s) };
                    match web::run(&job, &c.cancel_job).map(|o| o.end) {
                        Ok(End::Joined) => ok += 1,
                        Ok(End::Pending) => failed.push(format!("{label}: waiting for the group to approve it")),
                        Ok(End::Refused) => refused.push(id),
                        Ok(_) => failed.push(format!("{label}: skipped")),
                        Err(e) => failed.push(format!("{label}: {e}")),
                    }
                    if c.cancelled() {
                        c.report("Join group", ok, ids.len(), failed);
                        return;
                    }
                }
                pending = refused;
                if pending.is_empty() {
                    break;
                }
                if round < ROUNDS {
                    c.say(format!("Roblox refused {}. Trying again in 15s…", pending.len()));
                    Self::pause(&c.cancel_job, Duration::from_secs(15));
                }
            }
            failed.extend(pending.iter().map(|&id| format!("{}: Roblox refused {ROUNDS} times", c.lock().label(id))));
            c.report("Join group", ok, ids.len(), failed);
        });
    }

    pub fn redeem(self: &Arc<Self>, ids: Vec<Uuid>, code: String) {
        self.job("Redeeming code", move |c| c.each("Redeem code", &ids, 400, |_, s| c.api.redeem(s, code.trim())));
    }

    /// Never replaces an existing address: if Roblox won't say, the account is left alone.
    pub fn add_emails(self: &Arc<Self>, emails: Vec<(Uuid, String)>) {
        self.job("Adding emails", move |c| {
            let emails: HashMap<_, _> = emails.into_iter().collect();
            let ids: Vec<Uuid> = emails.keys().copied().collect();
            c.each("Add emails", &ids, 1000, |a, s| {
                let password = c.lock().vault.secret(a, Secret::Password).ok_or("no saved password")?;
                match c.api.has_email(s) {
                    Some(false) => c.api.set_email(s, &emails[&a.id], &password),
                    Some(true) => Err("already has an email".into()),
                    None => Err("couldn't check its current email".into()),
                }
            });
        });
    }

    /// Asks Roblox who can be paid and whether the group can afford it, then asks the user.
    pub fn check_payout(self: &Arc<Self>, payer: Uuid, group: i64, ids: Vec<Uuid>, amount: i64) {
        self.job("Checking who can be paid", move |c| {
            let Some(mut s) = c.session(payer) else { return c.say("The payer's saved login can't be read.") };
            let users: Vec<(Uuid, i64)> = ids.iter().filter_map(|&id| Some((id, c.lock().vault.get(id)?.user_id))).collect();
            let known = match c.api.payout_eligibility(&mut s, group, &users.iter().map(|u| u.1).collect::<Vec<_>>()) {
                Ok(k) => k,
                Err(e) => return c.lock().messages.push(format!("Couldn't check who can be paid: {e}\n\nNothing was paid.")),
            };
            let funds = c.api.group_funds(&mut s, group);
            let mut st = c.lock();
            let (mut can, mut skipped) = (vec![], vec![]);
            for (id, user) in users {
                match known.get(&user).map_or("Roblox didn't say", String::as_str) {
                    "Eligible" => can.push(id),
                    "NotInGroup" => skipped.push(format!("{}: not in the group", st.label(id))),
                    "PayoutRestricted" => skipped.push(format!("{}: joined the group too recently", st.label(id))),
                    other => skipped.push(format!("{}: {other}", st.label(id))),
                }
            }
            let total = amount.saturating_mul(can.len() as i64);
            if can.is_empty() {
                st.messages.push(format!("None of these accounts can be paid.\n\n{}", skipped.join("\n")));
            } else if let Some(f) = funds.filter(|&f| f < total) {
                st.messages.push(format!("The group has {f} Robux, but this needs {total}. Nothing was paid."));
            } else {
                st.payout = Some(Payout { payer, group, amount, ids: can, skipped, funds });
            }
        });
    }

    /// Pays one account at a time, so one refusal doesn't stop the others.
    pub fn payout(self: &Arc<Self>, p: Payout) {
        self.job("Paying out", move |c| {
            let Some(mut s) = c.session(p.payer) else { return c.say("The payer's saved login can't be read.") };
            let (mut paid, mut failed) = (0, vec![]);
            for (i, &id) in p.ids.iter().enumerate() {
                // Roblox limits how fast payouts can be made.
                if i > 0 && !Self::pause(&c.cancel_job, Duration::from_millis(700)) {
                    failed.push(format!("{} not reached (cancelled)", p.ids.len() - i));
                    break;
                }
                let (label, user) = {
                    let st = c.lock();
                    let Some(a) = st.vault.get(id) else { continue };
                    (st.label(id), a.user_id)
                };
                c.say(format!("Paying {}/{}: {label}…", i + 1, p.ids.len()));
                match c.api.payout(&mut s, p.group, user, p.amount, &|| c.code(p.payer)) {
                    Ok(()) => {
                        paid += 1;
                        c.lock().log(false, format!("Paid {} Robux to {label} from group {}.", p.amount, p.group));
                    }
                    Err((stop, e)) => {
                        failed.push(format!("{label}: {e}"));
                        if stop {
                            let left = p.ids.len() - i - 1;
                            if left > 0 {
                                failed.push(format!("Stopped there, so {left} more weren't tried."));
                            }
                            break;
                        }
                    }
                }
            }
            c.report("Payout", paid, p.ids.len(), failed);
        });
    }

    pub fn check_funds(self: &Arc<Self>, payer: Uuid, group: i64) {
        self.lock().funds = "Checking…".into();
        let c = self.clone();
        std::thread::spawn(move || {
            let funds = c.session(payer).and_then(|mut s| c.api.group_funds(&mut s, group));
            c.lock().funds = match funds {
                Some(f) => format!("Group funds: {f} Robux"),
                None => "Couldn't read this group's funds. Is the payer its owner?".into(),
            };
            c.ctx.request_repaint();
        });
    }

    pub fn load_outfits(self: &Arc<Self>, id: Uuid) {
        self.lock().outfits = None;
        let c = self.clone();
        std::thread::spawn(move || {
            let user = c.lock().vault.get(id).map_or(0, |a| a.user_id);
            let s = c.session(id).ok_or("The saved login can't be read.".to_string());
            let r = s.and_then(|mut s| c.api.outfits(&mut s, user));
            c.lock().outfits = Some(r);
            c.ctx.request_repaint();
        });
    }

    pub fn wear(self: &Arc<Self>, id: Uuid, outfit: i64) {
        self.job("Changing outfit", move |c| c.each("Wear outfit", &[id], 0, |_, s| c.api.wear(s, outfit)));
    }

    pub fn load_servers(self: &Arc<Self>, place: i64, cursor: String) {
        self.lock().servers = None;
        let c = self.clone();
        std::thread::spawn(move || {
            let r = c.api.servers(place, &cursor);
            c.lock().servers = Some(r);
            c.ctx.request_repaint();
        });
    }

    pub fn find_games(self: &Arc<Self>, query: String) {
        let mut st = self.lock();
        let recent = if query.is_empty() { st.recent_games() } else { vec![] };
        // The user's own games need no waiting for Roblox.
        st.games = (!recent.is_empty()).then(|| Ok(vec![("Recently played".into(), recent)]));
        st.games_for = query.clone();
        drop(st);
        let c = self.clone();
        std::thread::spawn(move || {
            let r = c.api.games(&query);
            let mut st = c.lock();
            if st.games_for == query {
                match (&mut st.games, r) {
                    (Some(Ok(shown)), Ok(charts)) => {
                        shown.truncate(1); // two quick searches can both get here
                        shown.extend(charts);
                    }
                    (Some(Ok(_)), Err(e)) => st.status = format!("Couldn't load Roblox's charts: {e}"),
                    (games, r) => *games = Some(r),
                }
            }
            drop(st);
            c.ctx.request_repaint();
        });
    }

    pub fn load_game_icons(self: &Arc<Self>, places: Vec<i64>) {
        let c = self.clone();
        std::thread::spawn(move || {
            for (id, url) in c.api.game_icons(&places) {
                if let Some(a) = c.api.download(&url).and_then(|png| decode_png(&png)) {
                    c.lock().game_icons.push((id, a));
                    c.ctx.request_repaint();
                }
            }
        });
    }

    /// Looks for free names until they run out or it's stopped. Goes slowly on purpose: too many requests and
    /// Roblox ignores this connection for a while, logins and games included.
    pub fn check_names(self: &Arc<Self>, names: impl Iterator<Item = String> + Send + 'static) {
        let mut st = self.lock();
        st.names.stop();
        let run = st.names.run;
        (st.names.running, st.names.checked) = (true, 0);
        drop(st);
        let c = self.clone();
        std::thread::spawn(move || {
            if c.names_worker(names, run).is_some() {
                c.lock().names.stop();
            }
            c.ctx.request_repaint();
        });
    }

    /// None if it was stopped.
    fn names_worker(&self, mut names: impl Iterator<Item = String>, run: u64) -> Option<()> {
        loop {
            let batch: Vec<String> = names.by_ref().take(100).collect();
            if batch.is_empty() {
                return Some(());
            }
            // One request finds most of the taken ones; only the rest need asking about one by one.
            let taken = self.ask(run, || self.api.taken_names(&batch))?;
            let (gone, rest): (Vec<_>, Vec<_>) = batch.into_iter().partition(|n| taken.iter().any(|t| same(t, n)));
            self.lock().names.checked += gone.len();
            for name in rest {
                let free = self.ask(run, || self.api.name_free(&name))?;
                let mut st = self.lock();
                st.names.checked += 1;
                if free && !st.names.free.iter().any(|n| same(n, &name)) {
                    st.names.free.push(name);
                }
                drop(st);
                self.ctx.request_repaint();
                self.wait(run, Duration::from_millis(500))?;
            }
            self.ctx.request_repaint();
            if names.size_hint().1 != Some(0) {
                self.wait(run, Duration::from_secs(8))?;
            }
        }
    }

    /// Repeats a request until Roblox answers, waiting longer each time. None if stopped.
    fn ask<T>(&self, run: u64, request: impl Fn() -> Result<T, String>) -> Option<T> {
        let mut secs = 15;
        loop {
            self.wait(run, Duration::ZERO)?;
            match request() {
                Ok(v) => {
                    self.lock().names.error.clear();
                    return Some(v);
                }
                Err(e) => {
                    let mut st = self.lock();
                    if st.names.run == run {
                        st.names.error = format!("{}. Trying again in {secs} seconds.", e.trim_end_matches('.'));
                    }
                }
            }
            self.ctx.request_repaint();
            self.wait(run, Duration::from_secs(secs))?;
            secs = (secs * 2).min(300);
        }
    }

    /// None as soon as this search is stopped.
    fn wait(&self, run: u64, time: Duration) -> Option<()> {
        let end = Instant::now() + time;
        loop {
            if self.lock().names.run != run {
                return None;
            }
            if Instant::now() >= end {
                return Some(());
            }
            std::thread::sleep(Duration::from_millis(100).min(time));
        }
    }

    pub fn open_browser(&self, ids: &[Uuid]) {
        for &id in ids {
            let title = format!("Roblox: {}", self.lock().label(id));
            let r = match self.session(id) {
                Some(s) => web::open(&Job::browse(title, &s)),
                None => Err("The saved login can't be read.".into()),
            };
            if let Err(e) = r {
                self.lock().messages.push(e);
            }
        }
    }

    /// Fills in names for games in the history that don't have one.
    pub fn name_games(self: &Arc<Self>) {
        let c = self.clone();
        std::thread::spawn(move || {
            let (missing, asker) = {
                let st = c.lock();
                let missing: Vec<i64> =
                    st.settings.game_history.iter().filter(|g| g.name.is_empty()).map(|g| g.place_id).collect();
                let asker = st.vault.accounts().iter().find(|a| a.status == Status::Valid).map(|a| a.id);
                (missing, asker)
            };
            let Some(mut s) = asker.and_then(|id| c.session(id)).filter(|_| !missing.is_empty()) else { return };
            let names = c.api.place_names(&mut s, &missing);
            let mut st = c.lock();
            for g in &mut st.settings.game_history {
                if let Some(n) = names.get(&g.place_id) {
                    g.name = n.clone();
                }
            }
            st.settings.save();
            c.ctx.request_repaint();
        });
    }

    // ---------- Clipboard and files ----------

    /// Copies text; secrets are wiped from the clipboard later unless something replaced them.
    pub fn copy(&self, text: String, secret: bool) {
        use windows::Win32::System::DataExchange::*;
        self.ctx.copy_text(text);
        let secs = self.lock().settings.clipboard_clear_seconds;
        if !secret || secs == 0 {
            return;
        }
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500)); // the UI writes the clipboard after this frame
            // SAFETY: plain calls; the clipboard is closed if it was opened.
            unsafe {
                let ours = GetClipboardSequenceNumber();
                std::thread::sleep(Duration::from_secs(secs.into()));
                if GetClipboardSequenceNumber() == ours && OpenClipboard(None).is_ok() {
                    let _ = EmptyClipboard();
                    let _ = CloseClipboard();
                }
            }
        });
    }

    pub fn export_logins(self: &Arc<Self>, ids: Vec<Uuid>) {
        let c = self.clone();
        std::thread::spawn(move || {
            let lines: Vec<String> = {
                let st = c.lock();
                let line = |a: &Account| Some(format!("{}:{}", a.username, st.vault.secret(a, Secret::Password)?));
                ids.iter().filter_map(|&id| st.vault.get(id)).filter_map(line).collect()
            };
            if lines.is_empty() {
                c.lock().messages.push("None of those accounts have a saved password.".into());
            } else if let Some(path) = rfd::FileDialog::new()
                .set_file_name(format!("roblox-logins-{}.txt", Local::now().format("%Y-%m-%d")))
                .add_filter("Text file", &["txt"])
                .save_file()
            {
                match std::fs::write(path, lines.join("\r\n")) {
                    Ok(()) => c.lock().status = format!("Exported {} login(s).", lines.len()),
                    Err(e) => c.lock().messages.push(format!("Couldn't write the file: {e}")),
                }
            }
            c.ctx.request_repaint();
        });
    }

    pub fn export_vault(self: &Arc<Self>) {
        let c = self.clone();
        std::thread::spawn(move || {
            let name = format!("method-vault-{}.json", Local::now().format("%Y-%m-%d"));
            let picked = rfd::FileDialog::new().set_file_name(name).add_filter("Vault backup", &["json"]).save_file();
            let Some(to) = picked else { return };
            c.say(match std::fs::copy(data_dir().join("vault.json"), to) {
                Ok(_) => "Vault exported.".into(),
                Err(e) => format!("Export failed: {e}"),
            });
        });
    }

    /// Reads the password file a browser exports and offers its Roblox logins.
    pub fn pick_passwords(self: &Arc<Self>) {
        let c = self.clone();
        std::thread::spawn(move || {
            let Some(from) = rfd::FileDialog::new().add_filter("Exported passwords", &["csv"]).pick_file() else { return };
            let text = std::fs::read(from).map_err(|e| e.to_string());
            let found = text.and_then(|b| String::from_utf8(b).map_err(|_| "it isn't a text file".into())).and_then(|t| roblox_passwords(&t));
            let mut st = c.lock();
            match found {
                Ok(l) if l.is_empty() => st.messages.push("That file has no saved Roblox logins.".into()),
                Ok(l) => st.passwords = Some(l),
                Err(e) => st.messages.push(format!("That file can't be imported: {e}.")),
            }
            c.ctx.request_repaint();
        });
    }

    pub fn pick_vault(self: &Arc<Self>) {
        let c = self.clone();
        std::thread::spawn(move || {
            if let Some(from) = rfd::FileDialog::new().add_filter("Vault backup", &["json"]).pick_file() {
                c.import_vault(&from);
            }
        });
    }

    // ---------- Updates ----------

    /// Offers a newer version if there is one. `asked` also reports when there isn't.
    pub fn check_update(self: &Arc<Self>, asked: bool) {
        let c = self.clone();
        std::thread::spawn(move || {
            let found = update::check(&c.api);
            let mut st = c.lock();
            match found {
                Ok(Some(u)) => st.update = Some(u),
                Ok(None) if asked => st.messages.push("You have the newest version.".into()),
                Err(e) if asked => st.messages.push(format!("Couldn't check for updates: {e}.")),
                Ok(None) => {}
                Err(e) => st.log(true, format!("Couldn't check for updates: {e}.")),
            }
            c.ctx.request_repaint();
        });
    }

    /// Updates once no other job is running. An account check is cut short, since one often runs when Method opens.
    pub fn install_update(self: &Arc<Self>, u: Update) {
        let c = self.clone();
        std::thread::spawn(move || {
            let mut told = false;
            while let Some(job) = c.busy_with() {
                if job == CHECKING {
                    c.cancel_job.store(true, Relaxed);
                } else if !told {
                    told = true;
                    c.lock().messages.push(format!("Method will update and restart by itself when this is done: {job}."));
                    c.ctx.request_repaint();
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            c.download_update(u);
        });
    }

    fn busy_with(&self) -> Option<String> {
        self.lock().job.clone()
    }

    /// Downloads the update, swaps the exe and restarts.
    fn download_update(self: &Arc<Self>, u: Update) {
        self.job("Downloading the update", move |c| {
            c.say(format!("Downloading version {}…", u.version));
            let new = update::download(&c.api, &u);
            let mut st = c.lock();
            st.status.clear();
            if c.cancelled() {
                return;
            }
            let ready = if st.launching { Err("clients are being launched. Try again when that's done".into()) } else { new };
            let started = ready.and_then(|new| {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                update::swap(&exe, &new)?;
                std::process::Command::new(&exe).spawn().map_err(|e| {
                    let _ = std::fs::rename(exe.with_extension("old"), &exe);
                    format!("the new version didn't start: {e}")
                })
            });
            if let Err(e) = started {
                let text = format!("Method wasn't updated: {e}.");
                st.log(true, text.clone());
                st.messages.push(text);
                return;
            }
            st.save();
            st.shut_down();
            std::process::exit(0); // still holding the lock, so nothing else can save
        });
    }

    /// Replaces the vault with a copy of another and restarts. The current one is kept under a dated name.
    pub fn import_vault(&self, from: &Path) {
        if let Err(OpenError::Other(e)) = Vault::open(from, None) {
            self.lock().messages.push(format!("That vault can't be imported.\n\n{e}"));
            self.ctx.request_repaint();
            return;
        }
        let vault = data_dir().join("vault.json");
        let kept = data_dir().join(format!("vault.before-import-{}.json", Local::now().format("%Y%m%d-%H%M%S")));
        let mut st = self.lock(); // held until exit, so nothing can save over the new file
        let swapped = std::fs::copy(&vault, kept).and_then(|_| std::fs::read(from)).and_then(|b| write_atomic(&vault, &b));
        if let Err(e) = swapped {
            st.messages.push(format!("Import failed, nothing was changed: {e}"));
            return;
        }
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
        st.shut_down();
        std::process::exit(0);
    }

    // ---------- Launching ----------

    /// Works out where a pasted game goes. `panel` adds the launch bar's server fields.
    fn target(&self, input: &str, panel: Option<&Panel>, asker: Uuid) -> Result<Target, String> {
        if input.trim().is_empty() {
            return Err("Enter a place ID or a game link first.".into());
        }
        let p = launch::parse_link(input);
        let mut t = Target { place_id: p.place_id.unwrap_or(0), link_code: p.link_code, ..Default::default() };
        if let Some(panel) = panel {
            t.job_id = panel.job_id.trim().into();
            t.access_code = panel.access_code.trim().into();
            if !panel.link_code.trim().is_empty() {
                t.link_code = panel.link_code.trim().into();
            }
        }
        if !p.share_code.is_empty() {
            let mut s = self.session(asker).ok_or("The saved login can't be read.")?;
            (t.place_id, t.link_code) = self.api.resolve_share(&mut s, &p.share_code)?;
        }
        if t.place_id > 0 { Ok(t) } else { Err("There's no place ID in that game link.".into()) }
    }

    /// Picks each account's destination: its own game if it has one, otherwise `game` or the launch bar's.
    pub fn plan(&self, ids: &[Uuid], game: Option<&str>) -> Result<Vec<(Uuid, Target)>, String> {
        let panel = self.lock().panel.clone();
        let mut shared: Option<Target> = None;
        let mut plan = vec![];
        for &id in ids {
            let Some(own) = self.lock().vault.get(id).map(|a| a.game_override.clone()) else { continue };
            let t = if !own.trim().is_empty() {
                self.target(&own, None, id).map_err(|e| format!("{}'s own game: {e}", self.lock().label(id)))?
            } else if let Some(t) = &shared {
                t.clone()
            } else {
                let t = match game {
                    Some(g) => self.target(g, None, id)?,
                    None => self.target(&panel.game, Some(&panel), id)?,
                };
                shared.insert(t).clone()
            };
            plan.push((id, t));
        }
        if plan.is_empty() { Err("Select at least one account.".into()) } else { Ok(plan) }
    }

    /// Starts a batch in the background, or says why it can't.
    pub fn start(self: &Arc<Self>, plan: Vec<(Uuid, Target)>) -> Result<(), String> {
        let mut st = self.lock();
        if st.launching {
            return Err("A launch is already running.".into());
        }
        if plan.len() > 1 && !self.multi.load(Relaxed) {
            return Err("Several accounts can't run at once yet, because Roblox (or another account manager) was already \
                        open. Close it, wait a couple of seconds, and launch again."
                .into());
        }
        let State { settings, clients, .. } = &mut *st;
        let max = settings.tools.max_clients as usize;
        let (again, mut new): (Vec<_>, Vec<_>) = plan.into_iter().partition(|(id, _)| clients.iter().any(|c| c.id == *id));
        let running = clients.iter().filter(|c| !c.closing).count();
        // Clients are in the order they started.
        let old = clients.iter().filter(|c| !c.closing && !again.iter().any(|(id, _)| *id == c.id));
        let old: Vec<u32> = old.map(|c| c.pid).collect();
        let (close, room) = fit(max, running, old.len(), new.len(), settings.tools.auto_close_previous);
        if room == 0 && !new.is_empty() {
            return Err(format!("{running} client(s) are open and your limit is {max}. Change it under Client tools."));
        }
        if room < new.len() || close > 0 {
            let text = format!("Client limit {max}: launching {room} of {} and closing {close}.", new.len());
            st.log(true, text);
        }
        new.truncate(room);
        for &pid in &old[..close] {
            st.close_client(pid);
        }
        if new.is_empty() {
            return Err("Those accounts are already running.".into());
        }
        let plan = new;
        let skipped: Vec<String> = again.iter().map(|(id, _)| format!("{}: already running", st.label(*id))).collect();
        st.launching = true;
        self.cancel_launch.store(false, Relaxed);
        let places: HashSet<i64> = plan.iter().map(|(_, t)| t.place_id).collect();
        for p in places {
            let g = st.history(p);
            g.last_played = Utc::now();
            g.launch_count += 1;
        }
        st.settings.game_history.sort_by_key(|g| std::cmp::Reverse(g.last_played));
        st.settings.game_history.truncate(200);
        st.settings.save();
        for (id, _) in &plan {
            st.launch_text.insert(*id, "Queued".into());
        }
        let stagger = Duration::from_secs(st.panel.stagger.into());
        drop(st);

        let c = self.clone();
        std::thread::spawn(move || {
            let (mut ok, total) = (0, plan.len() + skipped.len());
            let mut failed = skipped;
            for (i, (id, t)) in plan.iter().enumerate() {
                let began = Instant::now();
                match c.launch_one(*id, t) {
                    Ok(()) => ok += 1,
                    Err(e) => {
                        failed.push(format!("{}: {e}", c.lock().label(*id)));
                        c.lock().launch_text.insert(*id, format!("Failed: {e}"));
                    }
                }
                // Measured start to start, so a slow launch doesn't add to the wait.
                let last = i + 1 == plan.len();
                if !last && !Self::pause(&c.cancel_launch, stagger.saturating_sub(began.elapsed())) {
                    for (id, _) in &plan[i + 1..] {
                        c.lock().launch_text.insert(*id, "Cancelled".into());
                    }
                    failed.push(format!("{} cancelled", plan.len() - i - 1));
                    break;
                }
            }
            c.lock().launching = false;
            c.report("Launch", ok, total, failed);
            let mut st = c.lock();
            st.alert(|t| t.webhook_on_launch, "Launch finished", format!("{ok} of {total} clients started."), 0x35B779);
            st.save(); // expired flags
            drop(st);
            c.name_games(); // for the Discord status
        });
        Ok(())
    }

    /// Launch button: plans off the UI thread, since share links need a request.
    pub fn launch(self: &Arc<Self>, ids: Vec<Uuid>) {
        let c = self.clone();
        std::thread::spawn(move || {
            if let Err(e) = c.plan(&ids, None).and_then(|p| c.start(p)) {
                c.say(e);
            }
        });
    }

    fn launch_one(&self, id: Uuid, target: &Target) -> Result<(), String> {
        let note = |text: &str| {
            self.lock().launch_text.insert(id, text.into());
            self.ctx.request_repaint();
        };
        if self.lock().clients.iter().any(|c| c.id == id) {
            return Err("already running".into());
        }
        self.sync_flags();

        note("Getting ticket");
        let mut s = self.session(id).ok_or("saved login can't be read")?;
        let ticket = self.api.ticket(&mut s).map_err(|e| {
            e.unwrap_or_else(|| {
                self.lock().expire(id);
                "login expired, log in again".into()
            })
        })?;

        let _one_at_a_time = self.launching.lock().unwrap();
        let before = launch::client_pids();
        note("Starting");
        let tracker = 100_000_000_000 + u64::from(random(u32::MAX));
        launch::shell_open(&launch::player_uri(&ticket, target, tracker, Utc::now().timestamp_millis()))?;

        let deadline = Instant::now() + Duration::from_secs(45);
        while Instant::now() < deadline {
            if !Self::pause(&self.cancel_launch, Duration::from_millis(500)) {
                return Err("cancelled".into());
            }
            let Some(&pid) = launch::client_pids().difference(&before).min() else { continue };
            self.lock().clients.push(Client {
                pid,
                id,
                started: Utc::now(),
                target: target.clone(),
                closing: false,
                window_seen: None,
                placements: 0,
                bounds: None,
                speed: Speed::Full, // tick_tools sets it
                borderless: false,
                cpu_time: None,
                usage: VecDeque::new(),
            });
            note("Running");
            return Ok(());
        }
        Err("Roblox didn't open. Is it installed, or was it updating?".into())
    }

    /// Brings Roblox's FFlags in line with the settings. Clients read them when they start.
    pub fn sync_flags(&self) {
        let mut st = self.lock();
        let s = &mut st.settings;
        let new = launch::flags(&s.tools.graphics, s.optimize_client, s.optimize_fps_cap);
        let old = std::mem::replace(&mut s.tools.written_flags, new.clone());
        launch::sync_flags(&old, &new);
        if old != new {
            s.save();
        }
    }

    /// Tiles the game windows, leaving pinned ones where they are.
    pub fn arrange(&self, columns: usize) {
        let st = self.lock();
        let t = &st.settings.tools;
        let loose = st.clients.iter().filter(|c| !t.pinned.contains_key(&c.id));
        let windows: Vec<_> = loose.filter_map(|c| launch::main_window(c.pid)).collect();
        let (gap, small) = (t.layout_gap as i32, t.allow_small_windows);
        drop(st);
        launch::arrange(&windows, columns, gap, small);
        self.say(match windows.len() {
            0 => "No game windows to arrange yet.".into(),
            n => format!("Arranged {n} window(s)."),
        });
    }

    // ---------- Background upkeep ----------

    fn ticker(self: Arc<Self>) {
        let mut presence_due = Instant::now();
        let mut last_check = Instant::now();
        let mut timers = Timers { trim: Instant::now(), afk: Instant::now(), clean: None, minimized: false };
        loop {
            self.tick_clients();
            self.tick_tools(&mut timers);
            self.tick_pictures();
            self.send_alerts();
            if Instant::now() >= presence_due {
                presence_due = Instant::now() + Duration::from_secs(45);
                let c = self.clone();
                std::thread::spawn(move || c.refresh_presence());
            }
            let (due, recheck) = {
                let mut st = self.lock();
                let idle = now_secs().saturating_sub(self.last_input.load(Relaxed));
                if st.settings.auto_lock_minutes > 0 && idle >= st.settings.auto_lock_minutes * 60 && !st.locked {
                    st.locked = true;
                    self.ctx.request_repaint();
                }
                let every = Duration::from_secs(60 * u64::from(st.settings.auto_validate_interval_minutes));
                let recheck = !every.is_zero() && last_check.elapsed() >= every && st.job.is_none();
                let due = take_due(&mut st.settings.schedules, Local::now().naive_local());
                if !due.is_empty() {
                    st.settings.save();
                }
                (due, recheck)
            };
            for s in due {
                let c = self.clone();
                std::thread::spawn(move || c.fire(&s));
            }
            if recheck {
                last_check = Instant::now();
                self.check(self.all());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    fn fire(self: &Arc<Self>, s: &Schedule) {
        let ids = self.lock().in_group(&s.group);
        let who = if s.group.is_empty() { "all accounts".into() } else { format!("group '{}'", s.group) };
        // A schedule names its game, so it overrides accounts' own games.
        let r = ids.first().ok_or("no accounts to launch".into()).and_then(|&first| self.target(&s.game, None, first));
        let r = r.and_then(|t| self.start(ids.iter().map(|&id| (id, t.clone())).collect()));
        let mut st = self.lock();
        match r {
            Ok(()) => st.log(false, format!("Schedule: launching {who} into {}.", s.game)),
            Err(e) => st.log(true, format!("Schedule for {who} skipped: {e}")),
        }
        self.ctx.request_repaint();
    }

    /// Notices closed clients, restores each window to where it was last time, and remembers moves.
    fn tick_clients(self: &Arc<Self>) {
        if self.lock().clients.is_empty() {
            return;
        }
        let alive = launch::client_pids();
        let mut st = self.lock();
        let (open, closed): (Vec<_>, Vec<_>) = std::mem::take(&mut st.clients).into_iter().partition(|c| alive.contains(&c.pid));
        st.clients = open;
        for c in &closed {
            st.launch_text.insert(c.id, "Closed".into());
            st.record_play(c);
            if let (Some(b), Some(a)) = (c.bounds, st.vault.get_mut(c.id)) {
                a.window_bounds = Some(b);
            }
            if !c.closing {
                let again = if st.settings.auto_rejoin { " Trying to rejoin." } else { "" };
                let text = format!("{}'s Roblox client closed.{again}", st.label(c.id));
                st.alert(|t| t.webhook_on_crash, "Client closed unexpectedly", text, 0xF0B232);
                if st.settings.auto_rejoin {
                    self.rejoin(&mut st, c);
                }
            }
        }
        if !closed.is_empty() {
            st.settings.save();
            st.save();
            self.ctx.request_repaint();
        }

        let labels: Vec<_> = st.clients.iter().map(|c| st.label(c.id)).collect();
        let State { clients, vault, settings, .. } = &mut *st;
        let tools = &settings.tools;
        for (c, label) in clients.iter_mut().zip(&labels) {
            if let Some((time, bytes)) = memory::usage(c.pid) {
                let now = Instant::now();
                if let Some((before, at)) = c.cpu_time.replace((time, now)) {
                    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
                    let cpu = time.saturating_sub(before) as f64 / 1e7 / (now - at).as_secs_f64() / cores * 100.0;
                    c.usage.push_back((cpu.min(100.0) as f32, bytes as f32 / 1048576.0));
                    if c.usage.len() > 60 {
                        c.usage.pop_front();
                    }
                }
            }
            let Some(h) = launch::main_window(c.pid) else { continue };
            let seen = *c.window_seen.get_or_insert_with(Instant::now);
            if tools.rename_windows {
                launch::set_title(h, label);
            }
            if tools.borderless {
                c.borderless |= launch::set_borderless(h, true);
            } else if std::mem::take(&mut c.borderless) {
                launch::set_borderless(h, false);
            }
            let small = tools.allow_small_windows;
            if let Some(&pin) = tools.pinned.get(&c.id) {
                if launch::window_bounds(h).is_some_and(|b| b != pin) {
                    launch::place_window(h, pin, small);
                }
                continue;
            }
            let saved = vault.get(c.id).and_then(|a| a.window_bounds);
            // Roblox resizes itself while loading, so place the window again a few seconds later.
            match saved {
                Some(b) if c.placements == 0 || (c.placements == 1 && seen.elapsed() > Duration::from_secs(4)) => {
                    launch::place_window(h, b, small);
                    c.placements += 1;
                }
                Some(_) if c.placements == 1 => {}
                _ => c.bounds = launch::window_bounds(h).or(c.bounds),
            }
        }
    }

    /// Takes pictures of the clients while the Monitor page is showing them.
    fn tick_pictures(&self) {
        let pids: Vec<u32> = {
            let st = self.lock();
            if st.watching.is_none_or(|t| t.elapsed() > Duration::from_secs(4)) {
                return;
            }
            st.clients.iter().map(|c| c.pid).collect()
        };
        let pictures = pids.into_iter().map(|pid| (pid, launch::main_window(pid).and_then(|h| crate::capture::window(h, 300)))).collect();
        self.lock().pictures = pictures;
        self.ctx.request_repaint();
    }

    fn send_alerts(self: &Arc<Self>) {
        let mut st = self.lock();
        let (alerts, url) = (std::mem::take(&mut st.alerts), st.settings.tools.webhook_url.clone());
        drop(st);
        if !alerts.is_empty() {
            let c = self.clone();
            std::thread::spawn(move || {
                if let Err(e) = roblox::webhook(&url, &alerts) {
                    c.lock().log(true, format!("The Discord alert wasn't sent: {e}."));
                }
            });
        }
    }

    pub fn test_webhook(self: &Arc<Self>) {
        let c = self.clone();
        std::thread::spawn(move || {
            let url = c.lock().settings.tools.webhook_url.clone();
            let r = roblox::webhook(&url, &[("It works".into(), "Method will post its alerts here.".into(), 0x35B779)]);
            c.say(r.map_or_else(|e| format!("The test wasn't sent: {e}."), |()| "Test alert sent.".into()));
        });
    }

    /// Fixes a client's window to where it is now, or lets it go.
    pub fn pin(&self, pid: u32) {
        let mut st = self.lock();
        let Some(id) = st.clients.iter().find(|c| c.pid == pid).map(|c| c.id) else { return };
        let label = st.label(id);
        let pinned = &mut st.settings.tools.pinned;
        let text = if pinned.remove(&id).is_some() {
            format!("{label}'s window can move again.")
        } else if let Some(b) = launch::main_window(pid).and_then(launch::window_bounds) {
            pinned.insert(id, b);
            format!("{label}'s window will stay where it is.")
        } else {
            "Restore the window first, then pin it.".into()
        };
        st.settings.save();
        st.status = text;
    }

    pub fn show_client(&self, pid: u32) {
        if let Some(h) = launch::main_window(pid) {
            input::focus(h);
        }
    }

    pub fn minimize(&self, pids: &[u32]) {
        launch::minimize(&pids.iter().filter_map(|&p| launch::main_window(p)).collect::<Vec<_>>());
    }

    // ---------- Setups ----------

    /// Remembers which accounts are open, their games and windows, and the tool switches.
    pub fn save_setup(&self, name: String) {
        let mut st = self.lock();
        if st.clients.is_empty() {
            st.status = "Launch the clients you want in the setup first.".into();
            return;
        }
        let some = |s: &String| (!s.is_empty()).then(|| s.clone());
        let accounts = st.clients.iter().map(|c| SetupAccount {
            account_id: c.id,
            label: st.vault.get(c.id).map(|a| a.username.clone()).unwrap_or_default(),
            place_id: c.target.place_id,
            job_id: some(&c.target.job_id),
            link_code: some(&c.target.link_code),
            access_code: some(&c.target.access_code),
            bounds: launch::main_window(c.pid).and_then(launch::window_bounds).or(c.bounds),
        });
        let t = &st.settings.tools;
        let setup = Setup {
            accounts: accounts.collect(),
            max_alts: t.max_alts,
            borderless: t.borderless,
            anti_afk: t.anti_afk,
            low_resource: st.settings.optimize_client,
            graphics: t.graphics.clone(),
            name,
        };
        st.status = format!("Saved setup '{}' with {} client(s).", setup.name, setup.accounts.len());
        let setups = &mut st.settings.tools.setups;
        setups.retain(|s| !same(&s.name, &setup.name));
        setups.push(setup);
        st.settings.save();
    }

    /// Puts a setup's switches back and launches its accounts that aren't open.
    pub fn run_setup(self: &Arc<Self>, name: &str) {
        let mut st = self.lock();
        let Some(setup) = st.settings.tools.setups.iter().find(|s| s.name == name).cloned() else { return };
        let mut plan = vec![];
        for a in &setup.accounts {
            if st.clients.iter().any(|c| c.id == a.account_id) {
                continue;
            }
            let Some(account) = st.vault.get_mut(a.account_id) else { continue };
            account.window_bounds = a.bounds.or(account.window_bounds);
            let text = |s: &Option<String>| s.clone().unwrap_or_default();
            let target = Target { place_id: a.place_id, job_id: text(&a.job_id), link_code: text(&a.link_code), access_code: text(&a.access_code) };
            plan.push((a.account_id, target));
        }
        if plan.is_empty() {
            st.status = format!("Everything in '{name}' is already open.");
            return;
        }
        drop(st);
        let started = self.start(plan);
        let mut st = self.lock();
        match started {
            Ok(()) => {
                // Only once it's really starting. The first client takes longer than this to read them.
                let t = &mut st.settings.tools;
                (t.max_alts, t.borderless, t.anti_afk, t.graphics) = (setup.max_alts, setup.borderless, setup.anti_afk, setup.graphics);
                st.settings.optimize_client = setup.low_resource;
                st.settings.save();
                st.log(false, format!("Running setup '{name}'."));
            }
            Err(e) => {
                st.log(true, format!("Setup '{name}' didn't start: {e}"));
                st.status = e;
            }
        }
    }

    // ---------- Finding a server ----------

    /// Fills the launch bar with the game and server a player is in.
    pub fn follow(self: &Arc<Self>, name: String) {
        self.job("Finding that player", move |c| {
            // Joins can be limited to friends, so ask as an account that's about to be launched.
            let asker = {
                let st = c.lock();
                let all = st.vault.accounts();
                let ask = all.iter().find(|a| st.selected.contains(&a.id)).or(all.iter().find(|a| a.status == Status::Valid));
                ask.or(all.first()).map(|a| a.id)
            };
            let Some(mut s) = asker.and_then(|id| c.session(id)) else { return c.say("Add an account first.") };
            let Some(user) = c.api.resolve_user(&name) else { return c.say(format!("There's no Roblox user named '{name}'.")) };
            let name = user.name;
            match c.api.whereabouts(&mut s, user.id) {
                Err(e) => c.say(format!("Couldn't look up {name}: {e}")),
                Ok((2, place, job)) if place > 0 => {
                    let mut st = c.lock();
                    let stagger = st.panel.stagger;
                    st.panel = Panel { game: place.to_string(), server_fields: !job.is_empty(), job_id: job, stagger, ..Default::default() };
                    st.status = if st.panel.job_id.is_empty() {
                        format!("Found {name}'s game, but not the server. Launching joins any server.")
                    } else {
                        format!("Found {name}. Select accounts and press Launch to join.")
                    };
                }
                Ok((2, ..)) => c.say(format!("{name} is in a game, but hides which one.")),
                Ok(_) => c.say(format!("{name} isn't in a game right now.")),
            }
        });
    }

    /// Fills the launch bar with a random public server that has room.
    pub fn random_server(self: &Arc<Self>, place: i64) {
        self.job("Finding a server", move |c| {
            let (mut open, mut cursor) = (vec![], String::new());
            for _ in 0..3 {
                match c.api.servers(place, &cursor) {
                    Ok((servers, next)) => {
                        open.extend(servers.into_iter().filter(|s| s.playing < s.max));
                        cursor = next;
                    }
                    Err(e) if open.is_empty() => return c.say(format!("Couldn't list the servers: {e}")),
                    Err(_) => break,
                }
                if cursor.is_empty() {
                    break;
                }
            }
            if open.is_empty() {
                return c.say("No open public servers found.");
            }
            let s = open.swap_remove(random(open.len() as u32) as usize);
            let mut st = c.lock();
            (st.panel.job_id, st.panel.server_fields) = (s.id, true);
            st.status = format!("Picked a server with {} of {} players. Press Launch to join.", s.playing, s.max);
        });
    }

    /// Max alts, automatic memory cleaning and anti-AFK.
    fn tick_tools(self: &Arc<Self>, t: &mut Timers) {
        // SAFETY: a plain query about our own window.
        let minimized = unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(crate::theme::window()) }.as_bool();
        if minimized && !t.minimized {
            memory::trim(std::process::id()); // most of what Method uses is only needed to draw
        }
        t.minimized = minimized;

        let front = launch::front_pid();
        let mut st = self.lock();
        let State { clients, settings, .. } = &mut *st;
        let tools = &settings.tools;
        for c in clients.iter_mut() {
            let want = launch::wanted_speed(tools.max_alts, settings.optimize_client, c.pid == front);
            if want != c.speed {
                launch::set_speed(c.pid, want);
                c.speed = want;
            }
        }
        let pids: Vec<u32> = clients.iter().map(|c| c.pid).collect();
        let due = |since: Instant, minutes: u32| minutes > 0 && since.elapsed() >= Duration::from_secs(60 * u64::from(minutes));

        if !tools.max_alts || pids.is_empty() {
            t.trim = Instant::now();
        } else if due(t.trim, tools.max_alts_trim_minutes) {
            t.trim = Instant::now();
            for &pid in pids.iter().filter(|&&p| p != front) {
                memory::trim(pid);
            }
        }

        let afk = tools.anti_afk && !pids.is_empty();
        let run_afk = afk && due(t.afk, tools.anti_afk_minutes);
        let jump = tools.anti_afk_mode == "Jump";
        if !afk || run_afk {
            t.afk = Instant::now();
        }

        let limit = tools.auto_ram_clean.then_some(tools.ram_clean_percent);
        if limit.is_some_and(|l| memory::status().0 >= l) && t.clean.is_none_or(|c| due(c, 5)) {
            t.clean = Some(Instant::now());
            // The one being played would stutter.
            let n = launch::client_pids().into_iter().filter(|&p| p != front && memory::trim(p)).count();
            if n > 0 {
                st.log(false, format!("Memory was nearly full, so it was cleaned for {n} client(s)."));
            }
        }
        drop(st);

        if run_afk {
            let c = self.clone();
            std::thread::spawn(move || {
                if let Some(missed @ 1..) = input::anti_afk(&pids, jump) {
                    c.lock().log(true, format!("Anti-AFK couldn't reach {missed} client(s). Windows kept another app in front."));
                }
            });
        }
    }

    /// The Clean buttons. `deep` also clears Windows' own caches, which needs admin.
    pub fn clean_memory(self: &Arc<Self>, deep: bool) {
        let c = self.clone();
        std::thread::spawn(move || {
            let before = memory::status().1;
            let what = if !deep {
                format!("Cleaned {} client(s)", launch::client_pids().into_iter().filter(|&p| memory::trim(p)).count())
            } else if memory::deep_clean_elevated() {
                "Deep clean done".into()
            } else {
                return c.say("The deep clean didn't run. It needs admin permission.");
            };
            c.say(format!("{what}. Free memory: {before:.1} GB before, {:.1} GB now.", memory::status().1));
        });
    }

    pub fn play_macro(self: &Arc<Self>) {
        let (loops, speed) = {
            let t = &self.lock().settings.tools;
            (t.macro_loops, t.macro_speed)
        };
        if let Err(e) = input::toggle_playing(self, loops, speed) {
            self.say(e);
        }
    }

    pub fn save_macro(self: &Arc<Self>) {
        let c = self.clone();
        std::thread::spawn(move || {
            let events = input::MACRO.lock().unwrap().events.clone();
            let Some(to) = macro_dialog().set_file_name("macro.json").save_file() else { return };
            let saved = serde_json::to_vec(&events).map_err(|e| e.to_string()).and_then(|b| write_atomic(&to, &b).map_err(|e| e.to_string()));
            c.say(saved.map_or_else(|e| format!("Couldn't save the macro: {e}"), |()| "Macro saved.".into()));
        });
    }

    pub fn load_macro(self: &Arc<Self>) {
        let c = self.clone();
        std::thread::spawn(move || {
            let Some(from) = macro_dialog().pick_file() else { return };
            let loaded = std::fs::read(from).map_err(|e| e.to_string()).and_then(|b| input::load(&b));
            let mut m = input::MACRO.lock().unwrap();
            let text = match loaded {
                Ok(_) if m.recording.is_some() => "Stop recording first.".into(),
                Ok(events) => {
                    m.events = events;
                    "Macro loaded.".into()
                }
                Err(e) => format!("That file isn't a macro: {e}"),
            };
            drop(m);
            c.say(text);
        });
    }

    pub fn hotkey(self: &Arc<Self>, action: &str) {
        let windows = || self.lock().clients.iter().filter_map(|c| launch::main_window(c.pid)).collect::<Vec<_>>();
        match action {
            "Show Alt Manager" => drop(input::focus(crate::theme::window())),
            "Arrange windows" => self.arrange(0),
            "Minimize all clients" => launch::minimize(&windows()),
            "Close all clients" => self.lock().close_all(),
            "Launch selected" => {
                let st = self.lock();
                if st.locked {
                    return;
                }
                let ids: Vec<Uuid> = st.in_group("").into_iter().filter(|id| st.selected.contains(id)).collect();
                drop(st);
                self.launch(ids);
            }
            "Toggle Max alts" | "Toggle anti-AFK" => {
                let mut st = self.lock();
                let tools = &mut st.settings.tools;
                let (name, on) = if action == "Toggle Max alts" { ("Max alts", &mut tools.max_alts) } else { ("Anti-AFK", &mut tools.anti_afk) };
                *on = !*on;
                let text = format!("{name} is {}.", if *on { "on" } else { "off" });
                st.status = text;
                st.settings.save();
            }
            input::PLAY => self.play_macro(),
            _ => {}
        }
        self.ctx.request_repaint();
    }

    fn rejoin(self: &Arc<Self>, st: &mut State, client: &Client) {
        let label = st.label(client.id);
        let t = &st.settings.tools;
        let (max, window, cooldown) = (t.rejoin_max_attempts, t.rejoin_window_minutes, t.rejoin_cooldown_minutes);
        match st.crashes.entry(client.id).or_default().crashed(Instant::now(), max, window, cooldown) {
            Verdict::Rejoin => {}
            Verdict::Paused => return,
            Verdict::Pause => {
                let text = format!("{label} keeps closing, so it won't rejoin for {cooldown} minutes.");
                st.log(true, text.clone());
                st.alert(|t| t.webhook_on_breaker, "Auto-rejoin paused", text, 0xE5534B);
                return;
            }
        }
        st.log(true, format!("{label} closed unexpectedly. Rejoining."));
        let (c, id, target) = (self.clone(), client.id, client.target.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            if c.lock().settings.auto_rejoin
                && let Err(e) = c.launch_one(id, &target)
            {
                c.lock().launch_text.insert(id, format!("Rejoin failed: {e}"));
            }
        });
    }

    pub fn apply_server_settings(self: &Arc<Self>) {
        let mut st = self.lock();
        if st.settings.local_api_enabled && st.settings.local_api_token.trim().is_empty() {
            st.settings.local_api_token = new_token();
            st.settings.save();
        }
        let (on, port, token) =
            (st.settings.local_api_enabled, st.settings.local_api_port, st.settings.local_api_token.clone());
        drop(st);
        self.server.stop();
        let error = if on { crate::server::start(self, port, token).err() } else { None };
        self.lock().api_error = error;
    }

    /// The 2-step code for right now, if a key is saved.
    pub fn code(&self, id: Uuid) -> Option<String> {
        let st = self.lock();
        totp(&st.vault.secret(st.vault.get(id)?, Secret::Totp)?, Utc::now().timestamp())
    }
}

/// Schedules due this minute, marked so they don't fire again today.
fn take_due(all: &mut [Schedule], now: chrono::NaiveDateTime) -> Vec<Schedule> {
    let (time, today) = (now.format("%H:%M").to_string(), now.format("%Y-%m-%d").to_string());
    let due = all.iter_mut().filter(|s| s.enabled && s.time == time && s.last_fired != today);
    due.map(|s| {
        s.last_fired = today.clone();
        s.enabled = s.daily;
        s.clone()
    })
    .collect()
}

fn macro_dialog() -> rfd::FileDialog {
    let dir = data_dir().join("macros");
    let _ = std::fs::create_dir_all(&dir);
    rfd::FileDialog::new().set_directory(dir).add_filter("Macro", &["json"])
}

fn decode_png(bytes: &[u8]) -> Option<Avatar> {
    let mut d = png::Decoder::new(std::io::Cursor::new(bytes));
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::GrayscaleAlpha => buf.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        _ => return None,
    };
    Some(Avatar { size: [info.width as usize, info.height as usize], rgba })
}

/// Accounts in the older AltManager app's vault, offered on the empty screen.
pub fn altmanager_vault() -> Option<(PathBuf, usize)> {
    let path = data_dir().with_file_name("AltManager").join("vault.json");
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    let n = v["Accounts"].as_array()?.len();
    (n > 0).then_some((path, n))
}

// ---------- Random values and text parsing ----------

fn random(below: u32) -> u32 {
    // Bias is under one in a million for the small ranges used here.
    getrandom::u32().expect("Windows always provides randomness") % below
}

fn pick(from: &str) -> char {
    char::from(from.as_bytes()[random(from.len() as u32) as usize])
}

pub fn new_token() -> String {
    (0..32).map(|_| pick("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789")).collect()
}

/// Every number below `total` once, in a scattered order that starts somewhere new each time.
fn scattered(total: u64) -> impl Iterator<Item = u64> + Send + 'static {
    let start = u64::from(random(u32::MAX));
    // The step is a prime that doesn't divide any total used here, so it reaches every number.
    (0..total).map(move |i| (start + i * 1_000_003) % total)
}

/// Every English word of 3 to 12 letters once. The list is Vim's US English spelling dictionary, without names.
pub fn real_words() -> impl Iterator<Item = String> + Send + 'static {
    let words: Vec<&str> = include_str!("../assets/words.txt").lines().collect();
    scattered(words.len() as u64).map(move |i| words[i as usize].into())
}

/// Endless invented five-letter words that can be said out loud, like "tevor" and "qevlo".
pub fn made_up_words() -> impl Iterator<Item = String> + Send + 'static {
    std::iter::repeat_with(|| {
        let shape = if random(2) == 0 { "cvcvc" } else { "cvccv" };
        shape.chars().map(|c| pick(if c == 'v' { "aeiouy" } else { "bcdfghjklmnpqrstvwxz" })).collect()
    })
}

/// Every allowed username of this length once.
pub fn short_names(len: u32, digits: bool, underscore: bool) -> impl Iterator<Item = String> + Send + 'static {
    let mut letters = b"abcdefghijklmnopqrstuvwxyz".to_vec();
    letters.extend(digits.then_some(b"0123456789").into_iter().flatten());
    letters.extend(underscore.then_some(b'_'));
    let base = letters.len() as u64;
    scattered(base.pow(len)).filter_map(move |mut n| {
        let mut name = String::new();
        for _ in 0..len {
            name.push(char::from(letters[(n % base) as usize]));
            n /= base;
        }
        // Roblox allows one underscore, not at either end.
        let ok = !name.starts_with('_') && !name.ends_with('_') && name.matches('_').count() < 2;
        ok.then_some(name)
    })
}

/// A pronounceable name plus digits, within Roblox's 3 to 20 characters.
pub fn random_username() -> String {
    let mut s: String = (0..3 + random(2)).flat_map(|_| [pick("bcdfghjklmnprstvwz"), pick("aeiou")]).collect();
    s[..1].make_ascii_uppercase();
    s + &(100 + random(9900)).to_string()
}

pub fn random_password() -> String {
    const SETS: [&str; 4] = ["ABCDEFGHJKLMNPQRSTUVWXYZ", "abcdefghijkmnpqrstuvwxyz", "23456789", "!@#$%*?"];
    let all = SETS.concat();
    let mut c: Vec<char> = SETS.iter().map(|s| pick(s)).chain((0..10).map(|_| pick(&all))).collect();
    for i in (1..c.len()).rev() {
        c.swap(i, random(i as u32 + 1) as usize); // so the guaranteed kinds aren't always first
    }
    c.into_iter().collect()
}

/// user:pass entries separated by commas or lines, or usernames and passwords on alternating lines.
pub fn parse_logins(text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.split(['\r', '\n', '\t']).map(str::trim).filter(|l| !l.is_empty()).collect();
    let pairs: Vec<(&str, &str)> = if lines.len() >= 2 && lines.len().is_multiple_of(2) && !text.contains([':', ',']) {
        lines.chunks(2).map(|p| (p[0], p[1])).collect()
    } else {
        lines.iter().flat_map(|l| l.split(',')).filter_map(|e| e.trim().split_once(':')).collect()
    };
    let mut out: Vec<(String, String)> = vec![];
    for (u, p) in pairs {
        if !u.trim().is_empty() && !p.is_empty() && !out.iter().any(|(o, _)| same(o, u.trim())) {
            out.push((u.trim().into(), p.into()));
        }
    }
    out
}

/// Rows of a CSV file. Quoted fields may hold commas, line breaks and doubled quotes.
fn csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field, mut quoted) = (vec![], vec![], String::new(), false);
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => field.extend(chars.next()),
            '"' if quoted || field.is_empty() => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\r' if !quoted && chars.peek() == Some(&'\n') => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    row.push(field);
    rows.push(row);
    rows
}

/// The Roblox usernames and passwords in the file Chrome, Edge, Brave, Opera, Firefox or Safari exports.
fn roblox_passwords(text: &str) -> Result<Vec<(String, String)>, String> {
    let rows = csv(text);
    let column = |name| rows[0].iter().position(|h| h.trim().eq_ignore_ascii_case(name));
    let (Some(url), Some(user), Some(pass)) = (column("url"), column("username"), column("password")) else {
        return Err("it needs url, username and password columns".into());
    };
    let mut out = vec![];
    for r in &rows[1..] {
        let (Some(url), Some(user), Some(pass)) = (r.get(url), r.get(user), r.get(pass)) else { continue };
        // Chrome saves logins from the phone app as android://...@com.roblox.client/
        let ours = crate::web::host_in(&url.replacen("http://", "https://", 1), &["roblox.com"])
            || url.starts_with("android://") && url.trim_end_matches('/').ends_with("@com.roblox.client");
        let login = (user.trim().to_owned(), pass.clone());
        if ours && !login.0.is_empty() && !pass.is_empty() && !out.contains(&login) {
            out.push(login);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins() {
        let p = |t| parse_logins(t).into_iter().map(|(u, p)| format!("{u}|{p}")).collect::<Vec<_>>();
        assert_eq!(p("a:1,b:2:3,\nA:9"), ["a|1", "b|2:3"]);
        assert_eq!(p("a\r\n1\r\nb\r\n2"), ["a|1", "b|2"]);
        assert!(p("a\nb\nc").is_empty() && p("a:,:b").is_empty());
    }

    #[test]
    fn browser_passwords() {
        let chrome = "\u{feff}name,url,username,password,note\r\n\
            www.roblox.com,https://www.roblox.com/login,Al,\"a,b\"\"c:d\",\"two\r\nlines\"\r\n\
            roblox.com,https://create.roblox.com/,Al,\"a,b\"\"c:d\",\r\n\
            Roblox,android://hash==@com.roblox.client/,Bo,p\"w ,\r\n\
            fake,https://roblox.com.evil.com/,X,x,\r\n\
            bank,https://bank.com/?roblox.com,X,x,\r\n\
            none,https://roblox.com/,,x,\r\n";
        let login = |u: &str, p: &str| (u.to_owned(), p.to_owned());
        assert_eq!(roblox_passwords(chrome).unwrap(), [login("Al", "a,b\"c:d"), login("Bo", "p\"w ")]);
        let firefox = "\"url\",\"username\",\"password\",\"httpRealm\"\n\"https://www.roblox.com\",\"Cy\",\"1\",";
        assert_eq!(roblox_passwords(firefox).unwrap(), [login("Cy", "1")]);
        assert!(roblox_passwords("a,b\n1,2").is_err() && roblox_passwords("").is_err());
    }

    #[test]
    fn short_names_cover_everything_once() {
        let all: Vec<String> = short_names(3, true, true).collect();
        assert_eq!(all.len(), 36 * 37 * 36);
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len());
        assert!(all.iter().all(|n| n.len() == 3 && !n.starts_with('_') && !n.ends_with('_')));
        assert_eq!(short_names(4, false, false).collect::<HashSet<_>>().len(), 26usize.pow(4));
        let words: HashSet<String> = real_words().collect();
        assert_eq!(words.len(), include_str!("../assets/words.txt").lines().count());
        assert!(words.iter().all(|w| (3..=12).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_lowercase())));
        assert!(made_up_words().take(500).all(|w| w.len() == 5));
    }

    #[test]
    fn generated_credentials_meet_roblox_rules() {
        for _ in 0..200 {
            let (u, p) = (random_username(), random_password());
            assert!((3..=20).contains(&u.len()) && u.chars().all(|c| c.is_ascii_alphanumeric()));
            assert!(p.len() == 14 && p.chars().any(|c| c.is_ascii_uppercase()) && p.chars().any(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn client_limit() {
        assert_eq!(fit(0, 9, 9, 5, true), (0, 5), "no limit");
        assert_eq!(fit(4, 3, 3, 5, false), (0, 1));
        assert_eq!(fit(4, 3, 3, 2, true), (1, 2), "closes only what's in the way");
        assert_eq!(fit(4, 3, 1, 5, true), (1, 2), "can't close the ones being asked for");
        assert_eq!(fit(2, 5, 5, 1, false), (0, 0));
    }

    #[test]
    fn crash_limit() {
        let (start, mut c) = (Instant::now(), Crashes::default());
        let mut at = |minute: u64| c.crashed(start + Duration::from_secs(60 * minute), 2, 5, 10);
        assert_eq!([at(0), at(1), at(2)], [Verdict::Rejoin, Verdict::Rejoin, Verdict::Pause]);
        assert_eq!([at(11), at(13)], [Verdict::Paused, Verdict::Rejoin]);
        assert_eq!([at(20), at(26), at(27)], [Verdict::Rejoin, Verdict::Rejoin, Verdict::Rejoin], "slow crashes don't add up");
    }

    #[test]
    fn schedules_fire_once() {
        let at = |d, h| chrono::NaiveDate::from_ymd_opt(2026, 1, d).unwrap().and_hms_opt(h, 0, 5).unwrap();
        let mut s = vec![Schedule::default(), Schedule { daily: false, ..Default::default() }];
        assert!(take_due(&mut s, at(1, 11)).is_empty());
        assert_eq!(take_due(&mut s, at(1, 12)).len(), 2);
        assert!(take_due(&mut s, at(1, 12)).is_empty(), "same minute");
        assert_eq!(take_due(&mut s, at(2, 12)).len(), 1, "only the daily one repeats");
    }
}

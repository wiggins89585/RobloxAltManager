//! On-disk records. Field names match the C# version's JSON, and `extra` round-trips keys this
//! version doesn't know, so either version can open the other's files.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use uuid::Uuid;

pub const UNGROUPED: &str = "Ungrouped";

pub fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA is always set on Windows")).join("Method")
}

/// Writes via a temp file so a crash mid-save can't leave a half-written file.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().expect("data files have a parent"))?;
    let tmp = path.with_extension("json.tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(tmp, path)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum Status {
    Valid,
    #[default]
    Unknown,
    Error,
    Expired,
    Banned,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Account {
    pub id: Uuid,
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub alias: String,
    pub group: String,
    pub encrypted_cookie: String,
    pub encrypted_password: String,
    pub encrypted_totp_secret: String,
    pub game_override: String,
    pub notes: String,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub sort_order: i32,
    pub proxy: String,
    pub window_bounds: Option<Bounds>,
    pub robux: Option<i64>,
    pub premium: Option<bool>,
    pub created: Option<DateTime<Utc>>,
    pub info_updated: Option<DateTime<Utc>>,
    pub status: Status,
    /// True once Roblox's ban details were read; only then can a ban be called permanent.
    pub ban_checked: bool,
    pub ban_ends: Option<DateTime<Utc>>,
    pub last_validated: Option<DateTime<Utc>>,
    pub added: DateTime<Utc>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Account {
    fn default() -> Self {
        Account {
            id: Uuid::new_v4(),
            user_id: 0,
            username: String::new(),
            display_name: String::new(),
            alias: String::new(),
            group: UNGROUPED.into(),
            encrypted_cookie: String::new(),
            encrypted_password: String::new(),
            encrypted_totp_secret: String::new(),
            game_override: String::new(),
            notes: String::new(),
            tags: vec![],
            favorite: false,
            sort_order: 0,
            proxy: String::new(),
            window_bounds: None,
            robux: None,
            premium: None,
            created: None,
            info_updated: None,
            status: Status::Unknown,
            ban_checked: false,
            ban_ends: None,
            last_validated: None,
            added: Utc::now(),
            extra: Map::new(),
        }
    }
}

impl Account {
    pub fn label(&self) -> &str {
        if self.alias.trim().is_empty() { &self.username } else { &self.alias }
    }

    pub fn perm_banned(&self) -> bool {
        self.status == Status::Banned && self.ban_checked && self.ban_ends.is_none()
    }

    /// A temporary ban shows the time left, a permanent one just "Banned".
    pub fn status_text(&self) -> String {
        match (self.status, self.ban_ends) {
            (Status::Banned, Some(end)) => {
                let left = end - Utc::now();
                match (left.num_days(), left.num_hours(), left.num_minutes()) {
                    (d, h, _) if d >= 1 => format!("Banned {d}d {}h", h % 24),
                    (_, h, _) if h >= 1 => format!("Banned {h}h"),
                    (_, _, m) if left.num_seconds() > 0 => format!("Banned {}m", m.max(1)),
                    _ => "Ban over".into(),
                }
            }
            (Status::Unknown, _) => "Unchecked".into(),
            (s, _) => format!("{s:?}"),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Preset {
    pub name: String,
    pub game: String,
    pub job_id: String,
    pub private_server_access_code: String,
    pub private_server_link_code: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Schedule {
    pub id: Uuid,
    pub enabled: bool,
    /// Empty = every account.
    pub group: String,
    pub game: String,
    /// Local HH:mm.
    pub time: String,
    pub daily: bool,
    /// yyyy-MM-dd of the last fire, so a schedule can't fire twice in its minute.
    pub last_fired: String,
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule {
            id: Uuid::new_v4(),
            enabled: true,
            group: String::new(),
            game: String::new(),
            time: "12:00".into(),
            daily: true,
            last_fired: String::new(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Play {
    pub account_id: Uuid,
    pub username: String,
    pub seconds: f64,
    pub sessions: u32,
    pub last_played: DateTime<Utc>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct GameHistory {
    pub place_id: i64,
    pub name: String,
    pub last_played: DateTime<Utc>,
    pub launch_count: u32,
    pub plays: Vec<Play>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Settings {
    pub launch_on_windows_startup: bool,
    pub always_on_top: bool,
    pub auto_update_enabled: bool,
    pub theme: String,
    /// #RRGGBB; replaces the theme's own accent.
    pub accent_color: String,
    /// How solid the glass themes are, 0 to 100.
    pub glass_frost: u32,
    pub auto_validate_on_startup: bool,
    pub auto_validate_interval_minutes: u32,
    pub auto_rejoin: bool,
    pub optimize_client: bool,
    pub optimize_fps_cap: u32,
    pub streamer_mode: bool,
    pub confirm_before_copy_password: bool,
    pub clipboard_clear_seconds: u32,
    pub auto_lock_minutes: u32,
    pub manual_order: bool,
    pub sort_mode: String,
    pub last_group: String,
    pub window_width: f32,
    pub window_height: f32,
    pub custom_groups: Vec<String>,
    pub local_api_enabled: bool,
    pub local_api_port: u16,
    pub local_api_token: String,
    pub presets: Vec<Preset>,
    pub game_history: Vec<GameHistory>,
    pub schedules: Vec<Schedule>,
    pub tools: Tools,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Hotkey {
    pub action: String,
    /// Such as "Ctrl+Alt+M"; empty = none.
    pub keys: String,
}

/// Roblox graphics settings, applied when a client starts.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Graphics {
    pub enabled: bool,
    /// 0 = Roblox's own.
    pub fps_cap: u32,
    /// "Auto", or "1" to "10".
    pub quality: String,
    pub anti_aliasing: String,
    pub textures: String,
    pub graphics_api: String,
    pub no_grass: bool,
    pub gray_sky: bool,
    pub no_shadows: bool,
}

impl Default for Graphics {
    fn default() -> Self {
        let auto = || "Auto".to_string();
        Graphics {
            enabled: false,
            fps_cap: 0,
            quality: auto(),
            anti_aliasing: auto(),
            textures: auto(),
            graphics_api: auto(),
            no_grass: false,
            gray_sky: false,
            no_shadows: false,
        }
    }
}

/// One client in a saved setup. AltManager writes null for a missing server.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SetupAccount {
    pub account_id: Uuid,
    pub label: String,
    pub place_id: i64,
    pub job_id: Option<String>,
    pub link_code: Option<String>,
    pub access_code: Option<String>,
    pub bounds: Option<Bounds>,
}

/// Which accounts were open, where, and the tool switches at the time.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Setup {
    pub name: String,
    pub accounts: Vec<SetupAccount>,
    pub max_alts: bool,
    pub borderless: bool,
    pub anti_afk: bool,
    pub low_resource: bool,
    pub graphics: Graphics,
}

/// The Client tools page. AltManager's other tool settings survive in `extra`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Tools {
    pub max_alts: bool,
    /// 0 = never.
    pub max_alts_trim_minutes: u32,
    pub auto_ram_clean: bool,
    pub ram_clean_percent: u32,
    pub anti_afk: bool,
    pub anti_afk_minutes: u32,
    /// "Mouse nudge" or "Jump".
    pub anti_afk_mode: String,
    /// 0 = until stopped.
    pub macro_loops: u32,
    pub macro_speed: f64,
    pub hotkeys: Vec<Hotkey>,
    pub graphics: Graphics,
    /// The FFlags last written to Roblox's folder, so exactly those can be taken out again.
    pub written_flags: Map<String, Value>,
    pub borderless: bool,
    pub allow_small_windows: bool,
    pub rename_windows: bool,
    pub layout_gap: u32,
    /// 0 = no limit.
    pub max_clients: u32,
    pub auto_close_previous: bool,
    /// Accounts whose window always goes back to this place.
    pub pinned: HashMap<Uuid, Bounds>,
    pub rejoin_max_attempts: u32,
    pub rejoin_window_minutes: u32,
    pub rejoin_cooldown_minutes: u32,
    pub setups: Vec<Setup>,
    /// The setup to run when Method opens; empty = none.
    pub startup_setup: String,
    pub discord_rpc: bool,
    pub discord_app_id: String,
    /// "Watching", "Playing" or "Competing".
    pub discord_activity_type: String,
    pub discord_show_game: bool,
    pub discord_show_button: bool,
    pub webhook_url: String,
    pub webhook_on_crash: bool,
    pub webhook_on_breaker: bool,
    pub webhook_on_expired: bool,
    pub webhook_on_launch: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Tools {
    fn default() -> Self {
        let key = |action: &str, keys: &str| Hotkey { action: action.into(), keys: keys.into() };
        Tools {
            max_alts: false,
            max_alts_trim_minutes: 5,
            auto_ram_clean: false,
            ram_clean_percent: 85,
            anti_afk: false,
            anti_afk_minutes: 15,
            anti_afk_mode: "Mouse nudge".into(),
            macro_loops: 1,
            macro_speed: 1.0,
            hotkeys: vec![
                key("Show Alt Manager", "Ctrl+Alt+M"),
                key("Arrange windows", "Ctrl+Alt+A"),
                key("Minimize all clients", "Ctrl+Alt+H"),
                key("Record / stop macro", "Ctrl+Alt+R"),
                key("Play / stop macro", "Ctrl+Alt+P"),
            ],
            graphics: Graphics::default(),
            written_flags: Map::new(),
            borderless: false,
            allow_small_windows: true,
            rename_windows: true,
            layout_gap: 4,
            max_clients: 0,
            auto_close_previous: false,
            pinned: HashMap::new(),
            rejoin_max_attempts: 3,
            rejoin_window_minutes: 5,
            rejoin_cooldown_minutes: 10,
            setups: vec![],
            startup_setup: String::new(),
            discord_rpc: false,
            discord_app_id: String::new(),
            discord_activity_type: "Watching".into(),
            discord_show_game: true,
            discord_show_button: true,
            webhook_url: String::new(),
            webhook_on_crash: true,
            webhook_on_breaker: true,
            webhook_on_expired: true,
            webhook_on_launch: false,
            extra: Map::new(),
        }
    }
}

impl Tools {
    pub fn keys(&self, action: &str) -> &str {
        self.hotkeys.iter().find(|h| h.action == action).map_or("", |h| &h.keys)
    }

    pub fn set_keys(&mut self, action: &str, keys: String) {
        self.hotkeys.retain(|h| h.action != action);
        self.hotkeys.push(Hotkey { action: action.into(), keys });
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            launch_on_windows_startup: false,
            always_on_top: false,
            auto_update_enabled: true,
            theme: "Black & White".into(),
            accent_color: "#FFFFFF".into(),
            glass_frost: 45,
            auto_validate_on_startup: false,
            auto_validate_interval_minutes: 0,
            auto_rejoin: false,
            optimize_client: false,
            optimize_fps_cap: 20,
            streamer_mode: false,
            confirm_before_copy_password: true,
            clipboard_clear_seconds: 20,
            auto_lock_minutes: 0,
            manual_order: false,
            sort_mode: "Default".into(),
            last_group: String::new(),
            window_width: 0.0,
            window_height: 0.0,
            custom_groups: vec![],
            local_api_enabled: false,
            local_api_port: 7963,
            local_api_token: String::new(),
            presets: vec![],
            game_history: vec![],
            schedules: vec![],
            tools: Tools::default(),
            extra: Map::new(),
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        let path = data_dir().join("settings.json");
        let Ok(bytes) = std::fs::read(&path) else {
            let old = std::fs::read(data_dir().with_file_name("AltManager").join("settings.json")).ok();
            let Some(mut s) = old.and_then(|b| Settings::from_alt_manager(&b)) else { return Settings::default() };
            s.launch_on_windows_startup = s.launch_on_windows_startup && crate::ui::take_over_startup();
            s.save();
            return s;
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            // Start with defaults, but keep the unreadable file: the next save would overwrite it.
            let _ = std::fs::rename(&path, path.with_extension("json.bad"));
            Settings::default()
        })
    }

    /// Settings from the older Alt Manager, for the first time Method opens. The names are the same.
    fn from_alt_manager(bytes: &[u8]) -> Option<Settings> {
        fn drop_nulls(v: &mut Value) {
            match v {
                Value::Object(o) => {
                    o.retain(|_, v| !v.is_null());
                    o.values_mut().for_each(drop_nulls);
                }
                Value::Array(a) => a.iter_mut().for_each(drop_nulls),
                _ => {}
            }
        }
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let mut v: Value = serde_json::from_slice(bytes).ok()?;
        drop_nulls(&mut v);
        let mut s: Settings = serde_json::from_value(v).ok()?;
        let new = Settings::default();
        if !crate::theme::THEMES.iter().any(|t| t.0 == s.theme) {
            (s.theme, s.accent_color) = (new.theme, new.accent_color); // its default theme isn't in Method
        }
        (s.window_width, s.window_height) = (0.0, 0.0); // that window was laid out differently
        // It wrote these to Roblox's folder without a record, and turning them off should remove them.
        s.tools.written_flags = crate::launch::flags(&s.tools.graphics, s.optimize_client, s.optimize_fps_cap);
        Some(s)
    }

    pub fn save(&self) {
        // Best effort: losing a preference isn't worth interrupting anyone over.
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let _ = write_atomic(&data_dir().join("settings.json"), &json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_manager_settings() {
        let id = "d8e705ec-abbd-4a65-a5a3-da727dc50d3d";
        let old = format!(r##"{{"Theme":"Evergreen","AccentColor":"#35B779","WindowWidth":1114,"AutoRejoin":true,"CustomGroups":["Farm"],"LocalApiToken":null,"CardWidth":165,
            "Presets":[{{"Name":"P","Game":"5","JobId":null}}],
            "Schedules":[{{"Id":"{id}","Enabled":true,"Group":"Farm","Game":"5","Time":"08:30","Daily":true,"LastFired":""}}],
            "GameHistory":[{{"PlaceId":5,"Name":"G","LastPlayed":"0001-01-01T00:00:00+00:00","LaunchCount":3,"Plays":[{{"AccountId":"{id}","Username":"u","Seconds":60.5,"Sessions":2,"LastPlayed":"2026-11-05T21:24:27.1234567+01:00"}}]}}],
            "Tools":{{"Graphics":{{"Enabled":true,"FpsCap":30}},"Pinned":{{"{id}":{{"X":-5,"Y":1,"Width":800,"Height":600}}}},"MacroSpeed":1,
                "Setups":[{{"Name":"S","Accounts":[{{"AccountId":"{id}","Label":"u","PlaceId":5,"JobId":null,"LinkCode":null,"Bounds":null}}],"MaxAlts":true}}]}}}}"##);
        let s = Settings::from_alt_manager(format!("\u{feff}{old}").as_bytes()).unwrap();
        assert_eq!((s.theme.as_str(), s.accent_color.as_str(), s.window_width, s.auto_rejoin), ("Black & White", "#FFFFFF", 0.0, true));
        assert_eq!((s.custom_groups.len(), s.presets[0].game.as_str(), s.schedules[0].time.as_str()), (1, "5", "08:30"));
        assert_eq!((s.game_history[0].launch_count, s.game_history[0].plays[0].sessions), (3, 2));
        assert_eq!((s.tools.pinned.len(), s.tools.setups[0].accounts[0].place_id, s.tools.setups[0].max_alts), (1, 5, true));
        assert_eq!(s.tools.written_flags["DFIntTaskSchedulerTargetFps"], 30);
        assert!(s.tools.rename_windows && !s.tools.hotkeys.is_empty(), "missing settings keep their defaults");
        assert_eq!(Settings::from_alt_manager(old.replace("Evergreen", "Nord").as_bytes()).unwrap().accent_color, "#35B779");
        assert!(Settings::from_alt_manager(b"{broken").is_none());
    }
}

//! Shows what's running on the user's Discord profile, through the Discord app's local pipe.
use crate::model::Tools;
use crate::ops::{Core, State};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Error, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Pipes::PeekNamedPipe;

const APP_ICON: &str = "https://raw.githubusercontent.com/wiggins89585/RobloxAltManager/main/src/AltManager.App/Assets/RobloxAltManager.png";
const APP_PAGE: &str = "https://github.com/wiggins89585/RobloxAltManager/releases/latest";

/// What the profile card says.
#[derive(Default)]
struct Card {
    app: String,
    kind: String,
    clients: usize,
    accounts: usize,
    valid: usize,
    games: usize,
    since: i64,
    /// The game most clients are in: place id and name.
    game: Option<(i64, String)>,
    button: bool,
}

pub fn start(core: Arc<Core>) {
    std::thread::spawn(move || {
        let began = Utc::now();
        let mut link: Option<(File, String)> = None;
        let mut sent = (Value::Null, Instant::now());
        let mut wait_until = Instant::now();
        let mut icons: HashMap<i64, Option<String>> = HashMap::new();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let now = card(&core.lock(), began);
            let Some(card) = now else {
                // Discord clears the card itself when the pipe closes.
                link = None;
                wait_until = Instant::now();
                say(&core, "");
                continue;
            };
            if link.as_ref().is_none_or(|l| l.1 != card.app) {
                link = None;
                if Instant::now() < wait_until {
                    continue;
                }
                match connect(&card.app) {
                    Ok(pipe) => link = Some((pipe, card.app.clone())),
                    Err(e) => {
                        wait_until = Instant::now() + Duration::from_secs(15);
                        say(&core, &e);
                        continue;
                    }
                }
                sent.0 = Value::Null;
            }
            let icon = card.game.as_ref().and_then(|g| icons.entry(g.0).or_insert_with(|| core.api.place_icon(g.0)).clone());
            let activity = activity(&card, icon.as_deref());
            // Sending again every minute notices when Discord was restarted.
            if activity == sent.0 && sent.1.elapsed() < Duration::from_secs(60) {
                continue;
            }
            let Some((pipe, _)) = &mut link else { continue };
            let args = json!({ "pid": std::process::id(), "activity": activity });
            let body = json!({ "cmd": "SET_ACTIVITY", "args": args, "nonce": uuid::Uuid::new_v4() });
            match call(pipe, 1, &body) {
                Ok(()) => {
                    sent = (activity, Instant::now());
                    say(&core, "Showing on your Discord profile");
                }
                Err(e) => {
                    link = None;
                    wait_until = Instant::now() + Duration::from_secs(15);
                    say(&core, &e);
                }
            }
        }
    });
}

fn say(core: &Core, text: &str) {
    let mut st = core.lock();
    if st.discord != text {
        st.discord = text.into();
        core.ctx.request_repaint();
    }
}

fn card(st: &State, began: DateTime<Utc>) -> Option<Card> {
    let t: &Tools = &st.settings.tools;
    if !t.discord_rpc || t.discord_app_id.trim().is_empty() {
        return None;
    }
    let mut games: HashMap<i64, usize> = HashMap::new();
    for c in &st.clients {
        *games.entry(c.place()).or_default() += 1;
    }
    let top = games.iter().max_by_key(|(id, n)| (**n, **id)).map(|(id, _)| *id).filter(|_| t.discord_show_game);
    let game = top.and_then(|id| {
        let name = st.settings.game_history.iter().find(|g| g.place_id == id).map(|g| g.name.clone())?;
        (!name.is_empty()).then_some((id, name))
    });
    Some(Card {
        app: t.discord_app_id.trim().into(),
        kind: t.discord_activity_type.clone(),
        clients: st.clients.len(),
        accounts: st.vault.accounts().len(),
        valid: st.vault.accounts().iter().filter(|a| a.status == crate::model::Status::Valid).count(),
        games: games.len(),
        since: st.clients.iter().map(|c| c.started).min().unwrap_or(began).timestamp(),
        game,
        button: t.discord_show_button,
    })
}

fn activity(c: &Card, game_icon: Option<&str>) -> Value {
    // Discord refuses text shorter than 2 or longer than 128 characters.
    let fit = |s: &str| format!("{:<2}", s.chars().take(128).collect::<String>());
    let app = concat!("Method v", env!("CARGO_PKG_VERSION"));
    let alts = if c.clients == 1 { "1 alt".to_owned() } else { format!("{} alts", c.clients) };
    let (details, state) = match &c.game {
        _ if c.clients == 0 => ("Idle, no alts running".into(), format!("{} accounts, {} ready", c.accounts, c.valid)),
        Some((_, name)) if c.games > 1 => (name.clone(), format!("Running {alts} in {} games", c.games)),
        Some((_, name)) => (name.clone(), format!("Running {alts}")),
        None => (format!("Running {alts}"), format!("{} of {} accounts ready", c.valid, c.accounts)),
    };
    let assets = match (&c.game, game_icon) {
        (Some((_, name)), Some(icon)) => json!({ "large_image": icon, "large_text": fit(name), "small_image": APP_ICON, "small_text": app }),
        _ => json!({ "large_image": APP_ICON, "large_text": app }),
    };
    let mut a = json!({
        "type": match c.kind.as_str() { "Playing" => 0, "Competing" => 5, _ => 3 },
        "timestamps": { "start": c.since },
        "details": fit(&details),
        "state": fit(&state),
        "assets": assets,
        "instance": false,
    });
    if c.button {
        a["buttons"] = json!([{ "label": "Get Alt Manager", "url": APP_PAGE }]);
    }
    a
}

fn connect(app: &str) -> Result<File, String> {
    if !app.bytes().all(|b| b.is_ascii_digit()) {
        return Err("That isn't an Application ID. It's a long number.".into());
    }
    let pipe = (0..10).find_map(|i| File::options().read(true).write(true).open(format!(r"\\.\pipe\discord-ipc-{i}")).ok());
    let mut pipe = pipe.ok_or("Discord isn't running. Open the Discord desktop app.")?;
    call(&mut pipe, 0, &json!({ "v": 1, "client_id": app }))?;
    Ok(pipe)
}

/// Sends one message and waits for its answer. Any error means the pipe should be dropped.
fn call(pipe: &mut File, op: u32, body: &Value) -> Result<(), String> {
    let lost = |_: Error| "Lost the connection to Discord. Trying again soon.".to_string();
    write(pipe, op, body).map_err(lost)?;
    loop {
        let (op, answer) = read(pipe).map_err(lost)?;
        let why = || answer["data"]["message"].as_str().or(answer["message"].as_str()).unwrap_or("no reason given").to_owned();
        match op {
            1 if answer["evt"] == "ERROR" => return Err(format!("Discord didn't accept it: {}", why())),
            1 => return Ok(()),
            2 => return Err(format!("Discord refused the connection: {}", why())),
            3 => write(pipe, 4, &answer).map_err(lost)?, // ping, pong
            _ => {}
        }
    }
}

fn write(pipe: &mut File, op: u32, body: &Value) -> std::io::Result<()> {
    let body = body.to_string();
    let mut frame = [op.to_le_bytes(), (body.len() as u32).to_le_bytes()].concat();
    frame.extend(body.as_bytes());
    pipe.write_all(&frame)
}

fn read(pipe: &mut File) -> std::io::Result<(u32, Value)> {
    // A plain read would wait forever if Discord never answered.
    let deadline = Instant::now() + Duration::from_secs(5);
    let wait_for = |pipe: &File, bytes: u32| loop {
        let mut ready = 0;
        // SAFETY: the handle is open for as long as `pipe` is borrowed.
        unsafe { PeekNamedPipe(HANDLE(pipe.as_raw_handle()), None, 0, None, Some(&mut ready), None) }.map_err(|_| Error::last_os_error())?;
        if ready >= bytes {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Error::from(std::io::ErrorKind::TimedOut));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut head = [0; 8];
    wait_for(pipe, 8)?;
    pipe.read_exact(&mut head)?;
    let [op, len] = [&head[..4], &head[4..]].map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    if len > 60_000 {
        return Err(Error::from(std::io::ErrorKind::InvalidData));
    }
    let mut body = vec![0; len as usize];
    wait_for(pipe, len)?;
    pipe.read_exact(&mut body)?;
    Ok((op, serde_json::from_slice(&body).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_TYPE_BYTE};
    use windows::core::HSTRING;

    #[test]
    fn cards() {
        let mut c = Card { accounts: 9, valid: 7, ..Default::default() };
        assert_eq!(activity(&c, None)["details"], "Idle, no alts running");
        (c.clients, c.games, c.game, c.button) = (2, 1, Some((1, "X".into())), true);
        let a = activity(&c, Some("https://icon"));
        assert_eq!((&a["details"], &a["state"], &a["assets"]["large_image"]), (&json!("X "), &json!("Running 2 alts"), &json!("https://icon")));
        assert_eq!(a["type"], 3);
        assert_eq!(a["buttons"][0]["url"], APP_PAGE);
    }

    #[test]
    fn talks_to_discord() {
        let name = format!(r"\\.\pipe\method-test-{}", uuid::Uuid::new_v4());
        let server = unsafe { CreateNamedPipeW(&HSTRING::from(&name), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE, 1, 4096, 4096, 0, None) };
        let mut server = unsafe { File::from_raw_handle(server.0) };
        let fake = std::thread::spawn(move || {
            let _ = unsafe { ConnectNamedPipe(HANDLE(server.as_raw_handle()), None) };
            assert_eq!(read(&mut server).unwrap(), (0, json!({ "v": 1 })));
            write(&mut server, 3, &json!({ "ping": 1 })).unwrap();
            assert_eq!(read(&mut server).unwrap(), (4, json!({ "ping": 1 })));
            write(&mut server, 1, &json!({ "evt": "READY" })).unwrap();
            read(&mut server).unwrap();
            write(&mut server, 2, &json!({ "message": "bad id" })).unwrap();
            server // stays open until the client has read everything
        });
        let mut pipe = File::options().read(true).write(true).open(&name).unwrap();
        assert_eq!(call(&mut pipe, 0, &json!({ "v": 1 })), Ok(()));
        assert_eq!(call(&mut pipe, 1, &json!({})), Err("Discord refused the connection: bad id".into()));
        drop(fake.join().unwrap());
        assert!(call(&mut pipe, 1, &json!({})).is_err());
    }
}

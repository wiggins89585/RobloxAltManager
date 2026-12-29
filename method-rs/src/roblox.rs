//! Roblox web API. Nothing here shares a cookie jar: each request carries exactly the session it
//! was given.
use base64::{Engine, prelude::BASE64_STANDARD as B64};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use ureq::{Agent, Proxy, ProxyProtocol, http};
use uuid::Uuid;

pub const COOKIE: &str = ".ROBLOSECURITY";

/// One account's credentials for a run of requests. Roblox sometimes replaces the cookie in a
/// response; `cookie` is updated in place so later calls use the new one.
#[derive(Clone, Default)]
pub struct Session {
    /// The vault account to save a replaced cookie to, once there is one.
    pub id: Option<Uuid>,
    pub cookie: String,
    pub proxy: String,
}

pub struct User {
    pub id: i64,
    pub name: String,
    pub display: String,
}

pub enum Check {
    Valid(User),
    Expired,
    Banned,
    Error,
}

pub struct Server {
    pub id: String,
    pub playing: i64,
    pub max: i64,
    pub ping: Option<i64>,
}

pub struct Game {
    pub place: i64,
    pub name: String,
    pub playing: i64,
    /// Percent of votes that are likes.
    pub liked: Option<i64>,
    /// Set for games from the user's own history, which have no counts.
    pub last_played: Option<DateTime<Utc>>,
}

struct Reply {
    status: u16,
    headers: http::HeaderMap,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    /// Ok for 2xx, otherwise Roblox's own message.
    fn ok(self) -> Result<Reply, String> {
        if (200..300).contains(&self.status) {
            return Ok(self);
        }
        let j = self.json();
        let msg = j["errors"][0]["message"].as_str().or(j["message"].as_str()).filter(|m| !m.is_empty());
        Err(msg.map_or(format!("HTTP {}", self.status), str::to_owned))
    }
}

type OnRotate = Box<dyn Fn(Uuid, &str) + Send + Sync>;

pub struct Api {
    direct: Agent,
    proxied: Mutex<HashMap<String, Agent>>,
    csrf: Mutex<HashMap<String, String>>,
    on_rotate: OnRotate,
}

impl Api {
    pub fn new(on_rotate: OnRotate) -> Api {
        Api { direct: agent(None), proxied: Default::default(), csrf: Default::default(), on_rotate }
    }

    fn agent_for(&self, proxy: &str) -> Result<Agent, String> {
        if proxy.trim().is_empty() {
            return Ok(self.direct.clone());
        }
        // A bad proxy must fail, not quietly fall back to the user's own IP.
        let parsed = parse_proxy(proxy).ok_or("This account's proxy setting isn't valid.")?;
        let mut all = self.proxied.lock().unwrap();
        Ok(all.entry(proxy.into()).or_insert_with(|| agent(Some(parsed.to_ureq()))).clone())
    }

    fn send(&self, s: &mut Session, method: &str, url: &str, body: Option<Value>) -> Result<Reply, String> {
        self.send_with(s, method, url, body, &[])
    }

    /// Roblox answers the first write with 403 plus an x-csrf-token; retry once with it.
    fn send_with(&self, s: &mut Session, method: &str, url: &str, body: Option<Value>, extra: &[(&str, &str)]) -> Result<Reply, String> {
        let agent = self.agent_for(&s.proxy)?;
        for attempt in 0..2 {
            let mut req = http::Request::builder().method(method).uri(url);
            for (name, value) in extra {
                req = req.header(*name, *value);
            }
            if !s.cookie.is_empty() {
                req = req.header("Cookie", format!("{COOKIE}={}", s.cookie));
            }
            if method == "POST" {
                req = req.header("Referer", "https://www.roblox.com/").header("Content-Type", "application/json");
                if let Some(t) = self.csrf.lock().unwrap().get(&s.cookie) {
                    req = req.header("x-csrf-token", t);
                }
            }
            let sent = if method == "POST" {
                let text = body.as_ref().map(Value::to_string).unwrap_or_default();
                agent.run(req.body(text).map_err(|e| e.to_string())?)
            } else {
                agent.run(req.body(()).map_err(|e| e.to_string())?)
            };
            let mut res = sent.map_err(|e| format!("Couldn't reach Roblox: {e}"))?;
            let reply = Reply {
                status: res.status().as_u16(),
                headers: res.headers().clone(),
                body: res.body_mut().read_to_string().unwrap_or_default(),
            };
            self.note_rotation(s, &reply.headers);

            let token = reply.headers.get("x-csrf-token").and_then(|t| t.to_str().ok());
            if let (403, 0, Some(t)) = (reply.status, attempt, token) {
                self.csrf.lock().unwrap().insert(s.cookie.clone(), t.into());
                continue;
            }
            return Ok(reply);
        }
        unreachable!("the second attempt always returns")
    }

    fn note_rotation(&self, s: &mut Session, headers: &http::HeaderMap) {
        for sc in headers.get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()) {
            let first = sc.split(';').next().unwrap_or("");
            let Some(new) = first.strip_prefix(COOKIE).and_then(|v| v.strip_prefix('=')) else { continue };
            if new.is_empty() || new == s.cookie {
                continue;
            }
            let mut csrf = self.csrf.lock().unwrap();
            if let Some(t) = csrf.remove(&s.cookie) {
                csrf.insert(new.into(), t);
            }
            drop(csrf);
            s.cookie = new.into();
            if let Some(id) = s.id {
                (self.on_rotate)(id, new);
            }
        }
    }

    fn get(&self, s: &mut Session, url: &str) -> Result<Value, String> {
        Ok(self.send(s, "GET", url, None)?.ok()?.json())
    }

    pub fn get_public(&self, url: &str) -> Result<Value, String> {
        self.get(&mut Session::default(), url)
    }

    fn post(&self, s: &mut Session, url: &str, body: Option<Value>) -> Result<Value, String> {
        Ok(self.send(s, "POST", url, body)?.ok()?.json())
    }

    /// An expired cookie gets 401 here; 403 means the login works but the account is moderated.
    pub fn check(&self, s: &mut Session) -> Check {
        let Ok(r) = self.send(s, "GET", "https://users.roblox.com/v1/users/authenticated", None) else {
            return Check::Error;
        };
        match r.status {
            200 => user(&r.json()).map_or(Check::Error, Check::Valid),
            401 => Check::Expired,
            403 => Check::Banned,
            _ => Check::Error,
        }
    }

    /// The ones of these usernames (100 at most) that belong to someone.
    pub fn taken_names(&self, names: &[String]) -> Result<Vec<String>, String> {
        let body = json!({ "usernames": names, "excludeBannedUsers": false });
        let r = self.post(&mut Session::default(), "https://users.roblox.com/v1/usernames/users", Some(body))?;
        let users = r["data"].as_array().ok_or("Roblox sent an unexpected answer")?;
        Ok(users.iter().filter_map(|u| u["requestedUsername"].as_str().map(str::to_owned)).collect())
    }

    /// Whether someone could sign up with this username now: not taken, and allowed by Roblox.
    pub fn name_free(&self, name: &str) -> Result<bool, String> {
        let name = crate::launch::escape(name);
        let r = self.get_public(&format!("https://auth.roblox.com/v1/usernames/validate?username={name}&birthday=2000-01-01&context=Signup"))?;
        r["code"].as_i64().map(|c| c == 0).ok_or("Roblox sent an unexpected answer".into())
    }

    /// Finds a user by name, including banned ones.
    pub fn resolve_user(&self, name: &str) -> Option<User> {
        let body = json!({ "usernames": [name], "excludeBannedUsers": false });
        let r = self.post(&mut Session::default(), "https://users.roblox.com/v1/usernames/users", Some(body)).ok()?;
        user(&r["data"][0])
    }

    /// (read successfully, end date). Known with no end date means permanent.
    pub fn ban_info(&self, s: &mut Session) -> (bool, Option<DateTime<Utc>>) {
        let Ok(r) = self.get(s, "https://usermoderation.roblox.com/v1/not-approved") else { return (false, None) };
        let known = r["punishmentTypeDescription"].is_string();
        let end = r["endDate"].as_str().unwrap_or("");
        match end.parse() {
            Ok(t) => (known, Some(t)),
            // A date we can't read must not be mistaken for "no end date".
            Err(_) => (known && end.is_empty(), None),
        }
    }

    /// A single-use launch ticket. `Err(None)` means the cookie has expired.
    pub fn ticket(&self, s: &mut Session) -> Result<String, Option<String>> {
        let r = self.send(s, "POST", "https://auth.roblox.com/v1/authentication-ticket", Some(json!({})))?;
        if r.status == 401 {
            return Err(None);
        }
        let r = r.ok()?;
        let ticket = r.headers.get("rbx-authentication-ticket").and_then(|t| t.to_str().ok());
        Ok(ticket.ok_or_else(|| "Roblox didn't return a launch ticket.".to_string())?.into())
    }

    pub fn robux(&self, s: &mut Session) -> Option<i64> {
        self.get(s, "https://economy.roblox.com/v1/user/currency").ok()?["robux"].as_i64()
    }

    pub fn premium(&self, s: &mut Session, user: i64) -> Option<bool> {
        self.get(s, &format!("https://premiumfeatures.roblox.com/v1/users/{user}/validate-membership")).ok()?.as_bool()
    }

    pub fn created(&self, user: i64) -> Option<DateTime<Utc>> {
        self.get_public(&format!("https://users.roblox.com/v1/users/{user}")).ok()?["created"].as_str()?.parse().ok()
    }

    /// user id → (presence type, where they are).
    pub fn presence(&self, s: &mut Session, users: &[i64]) -> HashMap<i64, (i64, String)> {
        let mut out = HashMap::new();
        for ids in users.chunks(100) {
            let r = self.post(s, "https://presence.roblox.com/v1/presence/users", Some(json!({ "userIds": ids })));
            for p in list(&r.unwrap_or_default()["userPresences"]) {
                let place = p["lastLocation"].as_str().unwrap_or("").to_owned();
                out.insert(p["userId"].as_i64().unwrap_or(0), (p["userPresenceType"].as_i64().unwrap_or(0), place));
            }
        }
        out
    }

    /// (presence type, place id, server id) as this session sees it. Roblox leaves out what privacy settings hide.
    pub fn whereabouts(&self, s: &mut Session, user: i64) -> Result<(i64, i64, String), String> {
        let r = self.post(s, "https://presence.roblox.com/v1/presence/users", Some(json!({ "userIds": [user] })))?;
        let p = &r["userPresences"][0];
        let place = p["placeId"].as_i64().unwrap_or(0);
        Ok((p["userPresenceType"].as_i64().unwrap_or(0), place, p["gameId"].as_str().unwrap_or("").into()))
    }

    pub fn place_icon(&self, place: i64) -> Option<String> {
        let url = format!("https://thumbnails.roblox.com/v1/places/gameicons?placeIds={place}&size=512x512&format=Png");
        let r = self.get_public(&url).ok()?;
        Some(r["data"][0]["imageUrl"].as_str()?.into())
    }

    /// Headshot URLs that are ready. Roblox leaves out ones it's still rendering.
    pub fn headshots(&self, users: &[i64]) -> Vec<(i64, String)> {
        let mut out = vec![];
        for ids in users.chunks(100) {
            let ids = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
            let url = format!(
                "https://thumbnails.roblox.com/v1/users/avatar-headshot?userIds={ids}&size=48x48&format=Png&isCircular=false"
            );
            for t in list(&self.get_public(&url).unwrap_or_default()["data"]) {
                if let (Some("Completed"), Some(id), Some(url)) =
                    (t["state"].as_str(), t["targetId"].as_i64(), t["imageUrl"].as_str())
                {
                    out.push((id, url.into()));
                }
            }
        }
        out
    }

    pub fn download(&self, url: &str) -> Option<Vec<u8>> {
        self.direct.get(url).call().ok()?.body_mut().read_to_vec().ok()
    }

    pub fn download_large(&self, url: &str, time: Duration) -> Result<Vec<u8>, String> {
        let r = self.direct.get(url).config().timeout_global(Some(time)).build().call();
        let mut r = r.map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("HTTP {}", r.status().as_u16()));
        }
        r.body_mut().with_config().limit(200 << 20).read_to_vec().map_err(|e| e.to_string())
    }

    pub fn place_names(&self, s: &mut Session, places: &[i64]) -> HashMap<i64, String> {
        let mut out = HashMap::new();
        for ids in places.chunks(50) {
            let q = ids.iter().map(|i| format!("placeIds={i}")).collect::<Vec<_>>().join("&");
            let r = self.get(s, &format!("https://games.roblox.com/v1/games/multiget-place-details?{q}"));
            for d in list(&r.unwrap_or_default()) {
                if let (Some(id), Some(name)) = (d["placeId"].as_i64(), d["name"].as_str()) {
                    out.insert(id, name.into());
                }
            }
        }
        out
    }

    /// One page of public servers, plus the cursor for the next.
    pub fn servers(&self, place: i64, cursor: &str) -> Result<(Vec<Server>, String), String> {
        let r = self.get_public(&format!(
            "https://games.roblox.com/v1/games/{place}/servers/Public?sortOrder=Asc&limit=100&cursor={}",
            crate::launch::escape(cursor)
        ))?;
        let servers = list(&r["data"]).iter().filter_map(|s| {
            Some(Server {
                id: s["id"].as_str()?.into(),
                playing: s["playing"].as_i64().unwrap_or(0),
                max: s["maxPlayers"].as_i64().unwrap_or(0),
                ping: s["ping"].as_i64(),
            })
        });
        Ok((servers.collect(), r["nextPageCursor"].as_str().unwrap_or("").into()))
    }

    /// Games matching `query` as one unnamed list, or Roblox's charts by name when it's empty.
    pub fn games(&self, query: &str) -> Result<Vec<(String, Vec<Game>)>, String> {
        let (id, q) = (uuid::Uuid::new_v4(), crate::launch::escape(query));
        if query.is_empty() {
            let r = self.get_public(&format!("https://apis.roblox.com/explore-api/v1/get-sorts?sessionId={id}&device=computer&country=all"))?;
            let sorts = list(&r["sorts"]).iter();
            Ok(sorts.map(|s| (s["sortDisplayName"].as_str().unwrap_or("").into(), games(list(&s["games"])))).filter(|s| !s.1.is_empty()).collect())
        } else {
            let r = self.get_public(&format!("https://apis.roblox.com/search-api/omni-search?searchQuery={q}&sessionId={id}&pageToken=&pageType=all"))?;
            Ok(vec![(String::new(), games(list(&r["searchResults"]).iter().flat_map(|g| list(&g["contents"]))))])
        }
    }

    pub fn game_icons(&self, places: &[i64]) -> Vec<(i64, String)> {
        let ids = places.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        let r = self.get_public(&format!("https://thumbnails.roblox.com/v1/places/gameicons?placeIds={ids}&size=50x50&format=Png"));
        list(&r.unwrap_or_default()["data"]).iter().filter_map(|t| Some((t["targetId"].as_i64()?, t["imageUrl"].as_str()?.into()))).collect()
    }

    /// None if Roblox wouldn't say.
    pub fn in_group(&self, user: i64, group: i64) -> Option<bool> {
        let r = self.get_public(&format!("https://groups.roblox.com/v2/users/{user}/groups/roles")).ok()?;
        Some(r["data"].as_array()?.iter().any(|g| g["group"]["id"].as_i64() == Some(group)))
    }

    /// None if Roblox wouldn't say.
    pub fn has_email(&self, s: &mut Session) -> Option<bool> {
        let r = self.get(s, "https://accountsettings.roblox.com/v1/email").ok()?;
        r.is_object().then(|| r["emailAddress"].as_str().is_some_and(|e| !e.trim().is_empty()))
    }

    pub fn set_email(&self, s: &mut Session, email: &str, password: &str) -> Result<(), String> {
        let body = json!({ "emailAddress": email, "password": password });
        self.post(s, "https://accountsettings.roblox.com/v1/email", Some(body)).map(drop)
    }

    pub fn redeem(&self, s: &mut Session, code: &str) -> Result<(), String> {
        self.post(s, "https://apis.roblox.com/promotion-codes/v1/redeem", Some(json!({ "code": code }))).map(drop)
    }

    pub fn outfits(&self, s: &mut Session, user: i64) -> Result<Vec<(i64, String)>, String> {
        let r = self.get(s, &format!("https://avatar.roblox.com/v1/users/{user}/outfits?page=1&itemsPerPage=50"))?;
        let outfit = |o: &Value| Some((o["id"].as_i64()?, o["name"].as_str()?.to_owned()));
        Ok(list(&r["data"]).iter().filter_map(outfit).collect())
    }

    pub fn wear(&self, s: &mut Session, outfit: i64) -> Result<(), String> {
        self.post(s, &format!("https://avatar.roblox.com/v1/outfits/{outfit}/wear"), None).map(drop)
    }

    pub fn group_funds(&self, s: &mut Session, group: i64) -> Option<i64> {
        let url = format!("https://economy.roblox.com/v1/groups/{group}/currency");
        patiently(true, || self.send(s, "GET", &url, None)).ok()?.ok().ok()?.json()["robux"].as_i64()
    }

    /// user id → "Eligible", or why Roblox won't pay them.
    pub fn payout_eligibility(&self, s: &mut Session, group: i64, users: &[i64]) -> Result<HashMap<i64, String>, String> {
        let mut out = HashMap::new();
        for ids in users.chunks(20) {
            let q = ids.iter().map(|i| format!("userIds={i}")).collect::<Vec<_>>().join("&");
            let url = format!("https://economy.roblox.com/v1/groups/{group}/users-payout-eligibility?{q}");
            let r = patiently(true, || self.send(s, "GET", &url, None))?.ok()?.json();
            let all = r["usersGroupPayoutEligibility"].as_object().ok_or("Roblox didn't say who can be paid.")?;
            out.extend(all.iter().filter_map(|(id, state)| Some((id.parse().ok()?, state.as_str()?.to_owned()))));
        }
        Ok(out)
    }

    /// Pays one user. `code` gives the payer's current 2-step code. The error's bool means the
    /// next payouts would fail too, or this one may have gone through, so stop.
    pub fn payout(&self, s: &mut Session, group: i64, user: i64, amount: i64, code: &dyn Fn() -> Option<String>) -> Result<(), (bool, String)> {
        let url = format!("https://groups.roblox.com/v1/groups/{group}/payouts");
        let to = json!([{ "recipientId": user, "recipientType": "User", "amount": amount }]);
        let body = json!({ "PayoutType": "FixedAmount", "Recipients": to });
        // Only "too many requests" is safe to repeat: after any other failure it may have been paid.
        let pay = |s: &mut Session, proof: &[(&str, &str)]| {
            patiently(false, || self.send_with(s, "POST", &url, Some(body.clone()), proof))
                .map_err(|e| (true, format!("{e}. It may still have gone through, so check the group's payouts before trying again")))
        };
        let mut r = pay(s, &[])?;
        let header = |r: &Reply, name| r.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let id = header(&r, "rblx-challenge-id");
        if !(200..300).contains(&r.status) && !id.is_empty() {
            let kind = header(&r, "rblx-challenge-type");
            if !kind.eq_ignore_ascii_case("twostepverification") {
                let why = "Roblox asked for a security check that can't be done here. Make one payout on roblox.com, then try again";
                return Err((true, why.into()));
            }
            let proof = self.two_step(s, &id, &header(&r, "rblx-challenge-metadata"), code).map_err(|e| (true, e))?;
            r = pay(s, &[("rblx-challenge-id", &id), ("rblx-challenge-type", "twostepverification"), ("rblx-challenge-metadata", &proof)])?;
        }
        let status = r.status;
        r.ok().map(drop).map_err(|e| {
            let stop = matches!(status, 401 | 403 | 429 | 500..) || e.to_lowercase().contains("fund");
            (stop, if status >= 500 { format!("{e}. Check the group's payouts before trying again") } else { e })
        })
    }

    /// Answers Roblox's 2-step check with an authenticator code. Returns the proof to send along.
    fn two_step(&self, s: &mut Session, id: &str, metadata: &str, code: &dyn Fn() -> Option<String>) -> Result<String, String> {
        let meta: Value = B64.decode(metadata).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
        let (user, inner) = (text(&meta["userId"]), text(&meta["challengeId"]));
        if user.parse::<i64>().is_err() || meta["challengeId"].is_null() {
            return Err("Roblox sent a security check this app couldn't read".into());
        }
        let url = format!("https://twostepverification.roblox.com/v1/users/{user}/challenges/authenticator/verify");
        let mut verify = || {
            let code = code().ok_or("Roblox wants a 2-step code. Save the paying account's authenticator key first, then try again")?;
            let body = json!({ "challengeId": inner, "actionType": "Generic", "code": code });
            let r = self.post(s, &url, Some(body)).map_err(|e| format!("2-step check failed: {e}"))?;
            r["verificationToken"].as_str().map(str::to_owned).ok_or("2-step check gave no answer".to_string())
        };
        let token = verify().or_else(|_| {
            // Roblox may refuse a code it has already seen, so try once more with the next one.
            std::thread::sleep(Duration::from_secs(31 - Utc::now().timestamp() as u64 % 30));
            verify()
        })?;
        let proof = json!({ "verificationToken": token, "rememberDevice": false, "challengeId": inner, "actionType": "Generic" }).to_string();
        let body = json!({ "challengeId": id, "challengeType": "twostepverification", "challengeMetadata": proof });
        self.post(s, "https://apis.roblox.com/challenge/v1/continue", Some(body)).map_err(|e| format!("Roblox refused the 2-step check: {e}"))?;
        Ok(B64.encode(proof))
    }

    /// Turns a roblox.com/share code into (place id, private-server link code).
    pub fn resolve_share(&self, s: &mut Session, code: &str) -> Result<(i64, String), String> {
        let body = json!({ "linkId": code, "linkType": "Server" });
        let r = self.post(s, "https://apis.roblox.com/sharelinks/v1/resolve-link", Some(body))?;
        let inv = &r["privateServerInviteData"];
        match (inv["placeId"].as_i64(), inv["linkCode"].as_str()) {
            (Some(p), Some(c)) if p > 0 => Ok((p, c.into())),
            _ => Err("That share link isn't a private-server invite.".into()),
        }
    }
}

/// Repeats a request Roblox answers with "too many requests" and, if `errors`, with a server error.
fn patiently(errors: bool, mut f: impl FnMut() -> Result<Reply, String>) -> Result<Reply, String> {
    for wait in [1, 2, 4] {
        let r = f()?;
        if r.status != 429 && !(errors && r.status >= 500) {
            return Ok(r);
        }
        let asked = r.headers.get("retry-after").and_then(|v| v.to_str().ok()?.parse().ok());
        std::thread::sleep(Duration::from_secs(asked.unwrap_or(wait).min(15)));
    }
    f()
}

pub fn is_webhook(url: &str) -> bool {
    let Some((host, path)) = url.trim().strip_prefix("https://").and_then(|u| u.split_once('/')) else { return false };
    let discord = |d: &str| host == d || host.strip_suffix(d).is_some_and(|sub| sub.ends_with('.'));
    path.starts_with("api/webhooks/") && (discord("discord.com") || discord("discordapp.com"))
}

/// Posts (title, text, colour) alerts to the user's own Discord channel.
pub fn webhook(url: &str, alerts: &[(String, String, u32)]) -> Result<(), String> {
    if !is_webhook(url) {
        return Err("that isn't a Discord webhook link".into());
    }
    let agent = agent(None);
    for some in alerts.chunks(10) {
        let embeds: Vec<_> = some.iter().map(|(title, text, color)| json!({ "title": title, "description": text, "color": color })).collect();
        let body = json!({ "username": "Method", "embeds": embeds }).to_string();
        let r = patiently(false, || {
            // The link is a secret, so errors mustn't repeat it.
            let r = agent.post(url.trim()).header("Content-Type", "application/json").send(&body);
            let r = r.map_err(|_| "couldn't reach Discord".to_string())?;
            Ok(Reply { status: r.status().as_u16(), headers: r.headers().clone(), body: String::new() })
        })?;
        if !(200..300).contains(&r.status) {
            return Err(format!("Discord answered HTTP {}", r.status));
        }
    }
    Ok(())
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn games<'a>(all: impl IntoIterator<Item = &'a Value>) -> Vec<Game> {
    let mut seen = std::collections::HashSet::new();
    let game = |g: &Value| {
        let (up, down) = (g["totalUpVotes"].as_i64().unwrap_or(0), g["totalDownVotes"].as_i64().unwrap_or(0));
        Some(Game {
            place: g["rootPlaceId"].as_i64().filter(|&p| p > 0)?,
            name: g["name"].as_str()?.into(),
            playing: g["playerCount"].as_i64().unwrap_or(0),
            liked: (up + down > 0).then(|| up * 100 / (up + down)),
            last_played: None,
        })
    };
    all.into_iter().filter_map(game).filter(|g| seen.insert(g.place)).collect()
}

fn user(v: &Value) -> Option<User> {
    let name = v["name"].as_str()?.to_owned();
    Some(User { id: v["id"].as_i64()?, display: v["displayName"].as_str().unwrap_or(&name).into(), name })
}

fn agent(proxy: Option<Proxy>) -> Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    let tls = TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build();
    Agent::config_builder()
        .tls_config(tls)
        .proxy(proxy.or_else(Proxy::try_from_env))
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(concat!("Method/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

#[derive(Debug, PartialEq)]
pub struct ProxyParts {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    /// (user, password)
    pub login: Option<(String, String)>,
}

/// host:port, host:port:user:pass, or scheme://[user:pass@]host:port.
pub fn parse_proxy(text: &str) -> Option<ProxyParts> {
    let (scheme, rest) = text.trim().split_once("://").unwrap_or(("http", text.trim()));
    let scheme = scheme.to_ascii_lowercase();
    if !["http", "https", "socks4", "socks5"].contains(&scheme.as_str()) {
        return None;
    }
    let (login, addr) = match rest.rsplit_once('@') {
        Some((l, a)) => (Some(l.split_once(':').unwrap_or((l, ""))), a),
        None => (None, rest),
    };
    let mut parts = addr.splitn(4, ':');
    let (host, port) = (parts.next()?, parts.next()?.trim_end_matches('/').parse().ok()?);
    let login = match (login, parts.next(), parts.next()) {
        (l, None, None) => l,
        (None, Some(u), Some(p)) => Some((u, p)),
        _ => return None,
    };
    let login = login.map(|(u, p)| (u.to_owned(), p.to_owned()));
    (!host.is_empty()).then(|| ProxyParts { scheme, host: host.into(), port, login })
}

impl ProxyParts {
    fn to_ureq(&self) -> Proxy {
        let mut b = Proxy::builder(match self.scheme.as_str() {
            "https" => ProxyProtocol::Https,
            "socks4" => ProxyProtocol::Socks4,
            "socks5" => ProxyProtocol::Socks5,
            _ => ProxyProtocol::Http,
        })
        .host(&self.host)
        .port(self.port);
        if let Some((u, p)) = &self.login {
            b = b.username(u).password(p);
        }
        b.build().expect("host and port were checked by parse_proxy")
    }
}

/// Accepts a raw value, "name=value", or a whole Cookie header.
pub fn normalize_cookie(input: &str) -> Option<String> {
    let s = input.trim().trim_matches('"');
    for part in s.split(';').map(str::trim) {
        if let Some(v) = part.strip_prefix(COOKIE).and_then(|p| p.strip_prefix('=')) {
            return (!v.trim().is_empty()).then(|| v.trim().into());
        }
    }
    (s.starts_with("_|WARNING:") && !s.contains(';')).then(|| s.into())
}

fn base32(secret: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut value) = (vec![], 0, 0u32);
    for c in secret.trim().trim_end_matches('=').chars().filter(|c| !matches!(c, ' ' | '-')) {
        let digit = match c.to_ascii_uppercase() {
            c @ 'A'..='Z' => c as u32 - 'A' as u32,
            c @ '2'..='7' => c as u32 - '2' as u32 + 26,
            _ => return None,
        };
        value = (value << 5 | digit) & 0xFFFF;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((value >> bits) as u8);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The 6-digit code an authenticator app would show (RFC 6238).
pub fn totp(secret: &str, unix: i64) -> Option<String> {
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&base32(secret)?).ok()?;
    mac.update(&(unix / 30).to_be_bytes());
    let h = mac.finalize().into_bytes();
    let o = (h[19] & 15) as usize;
    let n = u32::from_be_bytes([h[o] & 0x7F, h[o + 1], h[o + 2], h[o + 3]]);
    Some(format!("{:06}", n % 1_000_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_games() {
        let found = json!([
            { "rootPlaceId": 5, "name": "A", "playerCount": 7, "totalUpVotes": 3, "totalDownVotes": 1 },
            { "rootPlaceId": 5, "name": "A again" },
            { "name": "a person, not a game" },
            { "rootPlaceId": 6, "name": "New" },
        ]);
        let got: Vec<_> = games(list(&found)).into_iter().map(|g| (g.place, g.name, g.playing, g.liked)).collect();
        assert_eq!(got, [(5, "A".into(), 7, Some(75)), (6, "New".into(), 0, None)]);
    }

    #[test]
    fn webhook_links() {
        for ok in ["https://discord.com/api/webhooks/1/x", " https://ptb.discord.com/api/webhooks/1/x"] {
            assert!(is_webhook(ok), "{ok}");
        }
        for bad in ["http://discord.com/api/webhooks/1/x", "https://evildiscord.com/api/webhooks/1/x", "https://discord.com/x", ""] {
            assert!(!is_webhook(bad), "{bad}");
        }
    }

    #[test]
    fn totp_matches_rfc_6238() {
        let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(totp(secret, 59).unwrap(), "287082");
        assert_eq!(totp(secret, 1111111109).unwrap(), "081804");
        assert_eq!(totp(" gezd-gnbv gy3tqojq gezdgnbvgy3tqojq== ", 59).unwrap(), "287082");
        assert_eq!(totp("not base32!", 59), None);
        assert_eq!(totp("", 59), None);
    }

    #[test]
    fn cookies() {
        assert_eq!(normalize_cookie("a=b; .ROBLOSECURITY=xyz ; c=d").unwrap(), "xyz");
        assert_eq!(normalize_cookie("\"_|WARNING:-x\"").unwrap(), "_|WARNING:-x");
        assert_eq!(normalize_cookie("hello"), None);
        assert_eq!(normalize_cookie(".ROBLOSECURITY="), None);
    }

    #[test]
    fn proxies() {
        let p = |s| parse_proxy(s).map(|p| (p.scheme, p.host, p.port, p.login));
        let login = Some(("u".to_string(), "p".to_string()));
        assert_eq!(p("1.2.3.4:80"), Some(("http".into(), "1.2.3.4".into(), 80, None)));
        assert_eq!(p("h:80:u:p"), Some(("http".into(), "h".into(), 80, login.clone())));
        assert_eq!(p("socks5://u:p@h:1080"), Some(("socks5".into(), "h".into(), 1080, login)));
        for bad in ["h", "h:x", "ftp://h:1", ":80", "h:80:u"] {
            assert_eq!(p(bad), None, "{bad}");
        }
        for ok in ["h:80", "https://h:80", "socks4://h:80", "socks5://a:b@h:80"] {
            parse_proxy(ok).unwrap().to_ureq();
        }
    }
}

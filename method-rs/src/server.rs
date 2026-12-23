//! Opt-in local API for scripts and Stream Deck. Loopback only, and everything but /ping needs the token.
use crate::ops::{Core, same};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering::Relaxed}};
use std::time::Duration;

/// The running listener's stop flag and port.
#[derive(Default)]
pub struct Handle(Mutex<Option<(Arc<AtomicBool>, u16)>>);

impl Handle {
    pub fn stop(&self) {
        if let Some((stop, port)) = self.0.lock().unwrap().take() {
            stop.store(true, Relaxed);
            let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, port)); // wakes the accept loop
        }
    }
}

pub fn start(core: &Arc<Core>, port: u16, token: String) -> Result<(), String> {
    // A listener that was just stopped can take a moment to let go of the port.
    let mut bound = TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    for _ in 0..10 {
        if bound.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        bound = TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    }
    let listener = bound.map_err(|e| format!("Couldn't use port {port}: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    *core.server.0.lock().unwrap() = Some((stop.clone(), port));
    let core = core.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop.load(Relaxed) {
                break;
            }
            let (Ok(stream), core, token) = (stream, core.clone(), token.clone()) else { continue };
            std::thread::spawn(move || {
                let _ = serve(stream, &core, &token);
            });
        }
    });
    Ok(())
}

fn serve(mut stream: TcpStream, core: &Arc<Core>, token: &str) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let Some(req) = read_request(&stream)? else { return Ok(()) };
    let (status, body) = route(&req, core, token);
    let body = body.to_string();
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n{body}",
        body.len()
    )
}

struct Request {
    method: String,
    path: String,
    auth: String,
    body: Vec<u8>,
}

fn read_request(stream: impl Read) -> std::io::Result<Option<Request>> {
    const MAX_HEAD: u64 = 64 * 1024;
    const MAX_BODY: u64 = 1024 * 1024;
    let mut r = BufReader::new(stream.take(MAX_HEAD + MAX_BODY));
    let (mut line, mut head, mut auth, mut length) = (String::new(), 0, String::new(), 0);
    r.read_line(&mut line)?;
    let mut parts = line.split(' ');
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else { return Ok(None) };
    let path = path.split('?').next().unwrap_or("").trim_end_matches('/');
    let (method, path) = (method.to_ascii_uppercase(), path.to_owned());
    loop {
        let mut line = String::new();
        head += r.read_line(&mut line)? as u64;
        if head > MAX_HEAD {
            return Ok(None);
        }
        let Some((k, v)) = line.trim_end().split_once(':') else { break };
        match k.to_ascii_lowercase().as_str() {
            "authorization" => auth = v.trim().into(),
            "content-length" => length = v.trim().parse().unwrap_or(0).min(MAX_BODY),
            _ => {}
        }
    }
    let mut body = vec![];
    r.take(length).read_to_end(&mut body)?;
    Ok(Some(Request { method, path, auth, body }))
}

fn authorized(header: &str, token: &str) -> bool {
    let given = match header.split_once(' ') {
        Some((scheme, t)) if scheme.eq_ignore_ascii_case("bearer") => t.trim().as_bytes(),
        _ => return false,
    };
    // Compares every byte, so timing doesn't reveal how much matched.
    !token.is_empty()
        && given.len() == token.len()
        && given.iter().zip(token.as_bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

fn route(req: &Request, core: &Arc<Core>, token: &str) -> (&'static str, Value) {
    let call = (req.method.as_str(), req.path.as_str());
    if call == ("GET", "/ping") {
        return ("200 OK", json!({ "ok": true, "app": "Method", "version": env!("CARGO_PKG_VERSION") }));
    }
    if !authorized(&req.auth, token) {
        let error = "Unauthorized. Send the header 'Authorization: Bearer <token>'.";
        return ("401 Unauthorized", json!({ "ok": false, "error": error }));
    }
    match call {
        ("GET", "/accounts") => {
            let st = core.lock();
            let presence = |id: &i64| match st.presence.get(id).map(|p| p.0) {
                Some(1) => "Online",
                Some(2) => "InGame",
                Some(3) => "InStudio",
                _ => "Offline",
            };
            let accounts: Vec<Value> = st.vault.accounts().iter().map(|a| json!({
                "id": a.id, "username": a.username, "userId": a.user_id, "group": a.group,
                "status": a.status, "favorite": a.favorite, "presence": presence(&a.user_id),
            })).collect();
            ("200 OK", json!({ "ok": true, "accounts": accounts }))
        }
        ("GET", "/groups") => ("200 OK", json!({ "ok": true, "groups": core.lock().groups() })),
        ("POST", "/launch") => {
            let body: Value = match serde_json::from_slice(&req.body) {
                Ok(b) => b,
                Err(_) if req.body.is_empty() => Value::Null,
                Err(_) => return ("400 Bad Request", json!({ "ok": false, "error": "Invalid JSON body." })),
            };
            match launch(core, &body) {
                Ok(n) => ("200 OK", json!({ "ok": true, "launched": n, "message": format!("Launching {n} account(s).") })),
                Err(e) => ("400 Bad Request", json!({ "ok": false, "launched": 0, "message": e })),
            }
        }
        _ => {
            let error = "Unknown endpoint. Try GET /ping, GET /accounts, GET /groups, POST /launch.";
            ("404 Not Found", json!({ "ok": false, "error": error }))
        }
    }
}

/// Launches the named accounts, else the group, else whatever is selected in the app.
fn launch(core: &Arc<Core>, body: &Value) -> Result<usize, String> {
    let text = |k: &str| body[k].as_str().map(str::trim).filter(|s| !s.is_empty());
    let ids: Vec<_> = {
        let st = core.lock();
        let names: Vec<&str> = body["accounts"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::trim).collect();
        if !names.is_empty() {
            let wanted = |a: &&crate::model::Account| names.iter().any(|n| same(n, &a.username) || *n == a.user_id.to_string());
            st.vault.accounts().iter().filter(wanted).map(|a| a.id).collect()
        } else if let Some(g) = text("group") {
            st.in_group(g)
        } else {
            st.selected.iter().copied().collect()
        }
    };
    if ids.is_empty() {
        return Err("No matching accounts.".into());
    }
    let plan = core.plan(&ids, text("game"))?;
    let n = plan.len();
    core.start(plan)?;
    core.lock().log(false, format!("Local API: launching {n} account(s)."));
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests() {
        let raw = b"post /launch/?x=1 HTTP/1.1\r\nHOST: x\r\nauthorization: Bearer t\r\nContent-Length: 2\r\n\r\n{}extra";
        let r = read_request(&raw[..]).unwrap().unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.auth.as_str(), &r.body[..]), ("POST", "/launch", "Bearer t", &b"{}"[..]));
        assert!(read_request(&b"garbage"[..]).unwrap().is_none());
        assert!(read_request(&[b'a'; 200_000][..]).unwrap().is_none());
    }

    #[test]
    fn tokens() {
        assert!(authorized("bearer abc", "abc"));
        for bad in ["", "abc", "Bearer ab", "Bearer abd", "Basic abc"] {
            assert!(!authorized(bad, "abc"), "{bad}");
        }
        assert!(!authorized("Bearer ", ""), "an empty token never matches");
    }
}

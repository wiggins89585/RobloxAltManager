//! Finds new versions on GitHub and swaps this exe for them. scripts/release.ps1 makes the releases.
use crate::roblox::Api;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/wiggins89585/RobloxAltManager/releases/latest";
const DOWNLOADS: &str = "https://github.com/wiggins89585/RobloxAltManager/releases/download/";

#[derive(Debug, PartialEq)]
pub struct Update {
    pub version: String,
    pub notes: String,
    url: String,
    sha256: String,
}

/// None if this is the newest version.
pub fn check(api: &Api) -> Result<Option<Update>, String> {
    newer(&api.get_public(LATEST)?, env!("CARGO_PKG_VERSION"))
}

fn newer(release: &Value, current: &str) -> Result<Option<Update>, String> {
    let number = |v: &str| v.split('.').map(|p| p.parse().ok()).collect::<Option<Vec<u32>>>();
    let version = release["tag_name"].as_str().unwrap_or("").trim_start_matches('v');
    let latest = number(version).ok_or("the latest release has no version number")?;
    if Some(latest) <= number(current) {
        return Ok(None);
    }
    let name = format!("Method-v{version}.exe");
    let asset = release["assets"].as_array().and_then(|a| a.iter().find(|a| a["name"] == name.as_str()));
    let asset = asset.ok_or(format!("release {version} has no {name}"))?;
    let url = asset["browser_download_url"].as_str().filter(|u| u.starts_with(DOWNLOADS));
    let sha256 = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|d| d.len() == 64);
    let (Some(url), Some(sha256)) = (url, sha256) else { return Err(format!("release {version} can't be verified")) };
    let notes = release["body"].as_str().unwrap_or("").trim().to_owned();
    Ok(Some(Update { version: version.into(), notes, url: url.into(), sha256: sha256.to_lowercase() }))
}

/// Downloads the new exe, checks it's the one GitHub lists, and returns it.
pub fn download(api: &Api, u: &Update) -> Result<Vec<u8>, String> {
    let bytes = api.download_large(&u.url, Duration::from_secs(600)).map_err(|e| format!("the download failed: {e}"))?;
    let sum: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if sum == u.sha256 { Ok(bytes) } else { Err("the download was damaged".into()) }
}

/// Puts `new` in place of `exe`. Windows lets a running exe be renamed, but not overwritten.
pub fn swap(exe: &Path, new: &[u8]) -> Result<(), String> {
    let (fresh, old) = (exe.with_extension("new"), exe.with_extension("old"));
    let fail = |e: std::io::Error| format!("the app's folder can't be changed ({e}). Move Method to a normal folder, or download it again");
    std::fs::write(&fresh, new).map_err(fail)?;
    let _ = std::fs::remove_file(&old);
    let swapped = std::fs::rename(exe, &old).and_then(|()| {
        std::fs::rename(&fresh, exe).inspect_err(|_| {
            let _ = std::fs::rename(&old, exe);
        })
    });
    swapped.map_err(|e| {
        let _ = std::fs::remove_file(&fresh);
        fail(e)
    })
}

/// Deletes the version an update replaced, once it has closed.
pub fn clean_up() {
    let Ok(exe) = std::env::current_exe() else { return };
    let old = exe.with_extension("old");
    std::thread::spawn(move || {
        for _ in 0..20 {
            if !old.exists() || std::fs::remove_file(&old).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions() {
        let asset = |url: String| json!({ "name": "Method-v2.10.0.exe", "digest": format!("sha256:{}", "A".repeat(64)), "browser_download_url": url });
        let release = |asset: Value| json!({ "tag_name": "v2.10.0", "body": " New \n", "assets": [{ "name": "other.zip" }, asset] });
        let good = release(asset(format!("{DOWNLOADS}v2.10.0/Method-v2.10.0.exe")));
        let u = newer(&good, "2.9.5").unwrap().unwrap();
        assert_eq!((u.version.as_str(), u.notes.as_str(), u.sha256), ("2.10.0", "New", "a".repeat(64)));
        assert_eq!(newer(&good, "2.10.0"), Ok(None));
        assert_eq!(newer(&json!({ "tag_name": "v1.0.32", "assets": [] }), "2.4.0"), Ok(None), "an old Alt Manager release");
        assert!(newer(&release(asset("https://evil.example/Method-v2.10.0.exe".into())), "2.9.5").is_err());
        assert!(newer(&json!({ "tag_name": "v9.0.0", "assets": [] }), "2.9.5").is_err());
        assert!(newer(&json!({ "message": "rate limited" }), "2.9.5").is_err());
    }

    #[test]
    fn swaps_the_exe() {
        let dir = std::env::temp_dir().join(format!("method-swap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let exe = dir.join("AltManager.exe");
        std::fs::write(&exe, "1").unwrap();
        for v in ["2", "3"] {
            swap(&exe, v.as_bytes()).unwrap();
            assert_eq!(std::fs::read_to_string(&exe).unwrap(), v);
        }
        assert_eq!(std::fs::read_to_string(exe.with_extension("old")).unwrap(), "2");
        assert!(!exe.with_extension("new").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

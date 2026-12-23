# Method

Roblox alt-account manager for Windows. One exe; needs the WebView2 runtime that ships with Windows 11.

```
cd method-rs
cargo run              # debug
cargo build --release  # method-rs/target/release/method.exe
cargo test
```

Accounts and settings live in `%LOCALAPPDATA%\Method`. Files written by the old C# version open as they are.

`method.exe --password-vault` creates a new vault with a master password, instead of one tied to your Windows account.

| In `method-rs/src` | What it does |
|---|---|
| `model.rs`, `vault.rs` | Accounts, settings, encryption |
| `roblox.rs` | Roblox web requests |
| `launch.rs`, `capture.rs` | Starting clients, their windows and graphics FFlags, pictures for the Monitor page |
| `ops.rs` | Everything the buttons do |
| `input.rs`, `memory.rs` | Hotkeys, macros, anti-AFK, memory cleaning |
| `discord.rs` | Discord profile status, off by default |
| `web.rs`, `../assets/` | Login, sign-up and browsing windows, each a separate short-lived process |
| `server.rs` | Local API, off by default |
| `ui.rs`, `theme.rs` | The window |
| `update.rs` | Updates from GitHub releases |

## Releasing

1. Raise the version in `method-rs/Cargo.toml`. Updaters only take a higher one.
2. `scripts/release.ps1` builds into `artifacts/v<version>`, so you can try it first.
3. Commit, push, then `scripts/release.ps1 -Publish` puts it on the RobloxAltManager releases page. Everyone is offered it from then on.

Each release has two files: the exe for Method's own updater, and a zip that Alt Manager 1.x's updater accepts. Keep the zip for as long as anyone may still have Alt Manager 1.x.

## Good to know

* The vault is locked to your Windows account, or to a master password (AES-GCM, PBKDF2-SHA256 with 600,000 rounds). Neither stops malware running as you while Method is open.
* Running several clients depends on Roblox's own lock names, so a Roblox update can break it. Open Method before any Roblox client.
* `%LOCALAPPDATA%\Method\backups` holds the last 30 copies of the vault: one every 3 hours, and one before accounts are removed. To go back, close Method and copy one over `vault.json`.
* Graphics and FPS settings only reach a normal Roblox install. Launchers such as Bloxstrap apply their own FFlags instead.
* Use only accounts you own, and keep to Roblox's Terms of Use.

#![windows_subsystem = "windows"]

mod capture;
mod discord;
mod input;
mod launch;
mod memory;
mod model;
mod ops;
mod roblox;
mod server;
mod theme;
mod ui;
mod update;
mod vault;
mod web;

use eframe::egui::{IconData, ViewportBuilder};
use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows::core::w;

fn main() {
    log_crashes();
    if std::env::args().any(|a| a == "--web") {
        return web::child();
    }
    if std::env::args().any(|a| a == "--memclean") {
        std::process::exit(if memory::deep_clean() { 0 } else { 1 });
    }
    // Two managers would overwrite each other's vault. The wait lets a restart hand over.
    // SAFETY: plain handle calls; the handle is kept until exit on purpose.
    let alone = unsafe {
        let h = CreateMutexW(None, false, w!("Method.SingleInstance")).expect("create mutex");
        matches!(WaitForSingleObject(h, 3000), WAIT_OBJECT_0 | WAIT_ABANDONED)
    };
    if !alone {
        rfd::MessageDialog::new().set_title("Method").set_description("Method is already open.").show();
        return;
    }

    update::clean_up();
    let multi = launch::hold_singleton(); // before anything can start a client
    let settings = model::Settings::load();
    let want_password = std::env::args().any(|a| a == "--password-vault");
    let size = if settings.window_width >= 760.0 { [settings.window_width, settings.window_height] } else { [860.0, 480.0] };
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("Method")
            .with_icon(IconData::default()) // empty = leave it to theme::attach
            .with_decorations(false) // ui.rs draws the top bar
            .with_transparent(true) // can't be turned on later, and the glass themes need it
            .with_inner_size(size)
            .with_min_inner_size([760.0, 400.0])
            .with_window_level(ui::level(settings.always_on_top)),
        ..Default::default()
    };
    let app = move |cc: &eframe::CreationContext<'_>| Ok(Box::new(ui::App::new(cc, settings, multi, want_password)) as Box<dyn eframe::App>);
    if let Err(e) = eframe::run_native("Method", options, Box::new(app)) {
        rfd::MessageDialog::new().set_title("Method couldn't start").set_description(e.to_string()).show();
    }
}

/// Panics go to crash.log, since a windowed app has no console to print them to.
fn log_crashes() {
    std::panic::set_hook(Box::new(|info| {
        use std::io::Write;
        let path = model::data_dir().join("crash.log");
        if let Ok(mut f) = std::fs::File::options().create(true).append(true).open(path) {
            let _ = writeln!(f, "{} v{} {info}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), env!("CARGO_PKG_VERSION"));
        }
    }));
}

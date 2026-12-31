use crate::input;
use crate::launch::parse_link;
use crate::model::*;
use crate::ops::{self, Core, State, same};
use crate::roblox::{normalize_cookie, parse_proxy, totp};
use crate::theme::{self, *};
use crate::vault::{OpenError, Secret, Vault};
use chrono::{Datelike, Utc};
use eframe::egui::{
    self, Align, Button, Color32, ComboBox, DragValue, Frame, Key, Layout, Margin, Modal, Modifiers, RichText, Role, ScrollArea, Sense,
    TextEdit, TextureHandle, Ui, ViewportCommand, WidgetInfo, vec2,
};
use egui_extras::{Column, TableBuilder};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}};
use std::time::{Duration, Instant};
use uuid::Uuid;

const SORTS: [&str; 8] = ["Default", "Name", "Robux (high)", "Robux (low)", "Newest", "Oldest", "Status", "Manual"];
const STATUSES: [&str; 5] = ["All", "Valid", "Expired", "Banned", "Unchecked"];

/// Work to do once the frame has let go of the state lock.
type Todo = Box<dyn FnOnce(&Arc<Core>)>;

#[derive(PartialEq, Clone, Copy)]
enum Find {
    Short(u32),
    RealWords,
    MadeUpWords,
}

#[derive(PartialEq, Clone, Copy)]
enum Page {
    Accounts,
    Games,
    Names,
    Schedules,
    Tools,
    Monitor,
    Log,
    Settings,
}

enum Dialog {
    Message(String),
    Confirm { text: String, button: &'static str, run: Todo },
    Prompt { title: String, hint: &'static str, text: String, check: fn(&str) -> Option<&'static str>, run: Box<dyn FnOnce(&Arc<Core>, String)> },
    Import { text: String, group: String },
    Bulk { text: String, group: String, delay: u32 },
    /// Each login with whether to use it.
    Passwords { logins: Vec<(bool, String, String)>, group: String },
    Create { text: String, count: u32, month: u32, day: u32, year: i32, gender: String, group: String },
    Emails { ids: Vec<Uuid>, text: String, error: String },
    Payout { ids: Vec<Uuid>, payer: Uuid, group: String, amount: i64 },
    Outfits { id: Uuid },
    Servers { place: i64 },
    FindGame { text: String, list: usize },
}

/// The window: a password prompt when the vault has one, then the manager.
pub struct App {
    ui: Option<Main>,
    settings: Option<Settings>,
    multi: Arc<AtomicBool>,
    password: String,
    error: String,
    new_vault: bool,
    text_menu: TextMenu,
}

#[derive(Default)]
struct TextMenu {
    /// The text box it's open for, and where that was clicked.
    open: Option<(egui::Id, egui::Pos2)>,
    /// What was selected in which text box; clicks clear it, so it's put back on opening and choosing.
    selection: Option<(egui::Id, egui::text::CCursorRange)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings, multi: Arc<AtomicBool>, want_password: bool) -> App {
        theme::fonts(&cc.egui_ctx);
        if let Ok(RawWindowHandle::Win32(h)) = cc.window_handle().map(|h| h.as_raw()) {
            theme::attach(h.hwnd.get());
        }
        theme::apply(&cc.egui_ctx, &settings.theme, &settings.accent_color, settings.glass_frost);
        let new_vault = want_password && !data_dir().join("vault.json").exists();
        let mut app = App { ui: None, settings: Some(settings), multi, password: String::new(), error: String::new(), new_vault, text_menu: TextMenu::default() };
        if !new_vault {
            app.open(&cc.egui_ctx, None);
        }
        app
    }

    fn screen(&mut self, ui: &mut Ui) {
        if let Some(main) = &mut self.ui {
            return main.show(ui);
        }
        let (title, button) =
            if self.new_vault { ("Create a master password", "Create vault") } else { ("Enter your master password", "Unlock") };
        if let Some(p) = password_screen(ui, title, button, &mut self.password, &self.error, true) {
            self.open(ui.ctx(), Some(&p));
        }
    }

    fn open(&mut self, ctx: &egui::Context, password: Option<&str>) {
        match Vault::open(&data_dir().join("vault.json"), password) {
            Ok(vault) => {
                let settings = self.settings.take().expect("the vault opens once");
                self.ui = Some(Main::new(Core::new(vault, settings, self.multi.clone(), ctx.clone())));
            }
            Err(OpenError::Password { wrong }) => self.error = if wrong { "That password is wrong.".into() } else { String::new() },
            Err(OpenError::Other(e)) => self.error = e,
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        resize_edges(ui.ctx());
        top_bar(ui);
        self.screen(ui);
        // Last, because a text box drawn after this would drop the focus the menu gives back.
        text_menu(ui.ctx(), &mut self.text_menu);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(main) = &self.ui {
            main.core.lock().shut_down();
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        // Panels cover the whole window, so on glass anything here would only thicken it.
        if pal().glass { [0.0; 4] } else { pal().bg.to_normalized_gamma_f32() }
    }
}

/// Returns the password once submitted. `needed` is false for vaults that don't have one.
fn password_screen(ui: &mut Ui, title: &str, button: &str, text: &mut String, error: &str, needed: bool) -> Option<String> {
    let mut go = false;
    egui::CentralPanel::default().show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            ui.heading(title);
            ui.add_space(12.0);
            if needed {
                let r = ui.add(TextEdit::singleline(text).password(true).hint_text("Master password").desired_width(260.0));
                go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if !go && ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                ui.colored_label(RED, error);
            }
            go |= primary(ui, true, button).clicked();
        });
    });
    (go && !(needed && text.is_empty())).then(|| std::mem::take(text))
}

fn reselect(ctx: &egui::Context, selection: Option<(egui::Id, egui::text::CCursorRange)>) {
    if let Some((id, range)) = selection && let Some(mut state) = egui::text_edit::TextEditState::load(ctx, id) {
        state.cursor.set_char_range(Some(range));
        state.store(ctx, id);
    }
}

/// Cut, copy and paste on right-click, which egui's text boxes don't have.
fn text_menu(ctx: &egui::Context, menu: &mut TextMenu) {
    use egui::text_edit::TextEditState;
    if ctx.input(|i| i.pointer.secondary_clicked()) {
        let under = ctx.interaction_snapshot(|s| s.contains_pointer.clone());
        let edit = under.into_iter().find(|&id| TextEditState::load(ctx, id).is_some());
        menu.open = edit.zip(ctx.input(|i| i.pointer.interact_pos()));
        menu.selection = menu.selection.filter(|s| Some(s.0) == edit);
        reselect(ctx, menu.selection);
    } else if menu.open.is_none() && !ctx.input(|i| i.pointer.secondary_down()) {
        let focused = ctx.memory(|m| m.focused());
        menu.selection = focused.and_then(|id| Some((id, TextEditState::load(ctx, id)?.cursor.char_range()?)));
    }
    let Some((edit, at)) = menu.open else { return };
    let mut open = true;
    let popup = egui::Popup::new(egui::Id::unique("text menu"), ctx.clone(), at, egui::LayerId::background());
    popup.kind(egui::PopupKind::Menu).layout(Layout::top_down_justified(Align::Min)).open_bool(&mut open).show(|ui| {
        for (name, command) in [("Cut", ViewportCommand::RequestCut), ("Copy", ViewportCommand::RequestCopy), ("Paste", ViewportCommand::RequestPaste)] {
            if ui.button(name).clicked() {
                reselect(ctx, menu.selection);
                ctx.memory_mut(|m| m.request_focus(edit));
                ctx.send_viewport_cmd(command);
                ctx.request_repaint();
            }
        }
    });
    if !open {
        menu.open = None;
    }
}

/// The window has no Windows title bar: this one drags it, and holds minimise, maximise and close.
fn top_bar(ui: &mut Ui) {
    let frame = Frame::new().fill(pal().panel);
    egui::Panel::top("top bar").frame(frame).exact_size(30.0).show(ui, |ui| {
        let ctx = ui.ctx().clone();
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let bar = ui.max_rect();
        let drag = ui.interact(bar, ui.scope_id().with("drag"), Sense::click_and_drag());
        if drag.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        ui.painter().text(bar.left_center() + vec2(14.0, 0.0), egui::Align2::LEFT_CENTER, "Method", strong(12.5), pal().text);
        let names = ["Close", if maximized { "Restore" } else { "Maximize" }, "Minimize"];
        for (i, name) in names.into_iter().enumerate() {
            let size = vec2(42.0, bar.height());
            let r = egui::Rect::from_min_size(bar.right_top() - vec2(size.x * (i + 1) as f32, 0.0), size);
            let b = ui.interact(r, ui.scope_id().with(i), Sense::click());
            b.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
            let hot = b.hovered() || b.has_focus();
            if hot {
                ui.painter().rect_filled(r, 0, if i == 0 { Color32::from_rgb(0xE8, 0x11, 0x23) } else { pal().hover });
            }
            let line = egui::Stroke::new(1.0, if hot && i == 0 { Color32::WHITE } else { pal().text });
            let c = egui::Rect::from_center_size(r.center(), vec2(9.0, 9.0));
            match i {
                0 => {
                    ui.painter().line_segment([c.left_top(), c.right_bottom()], line);
                    ui.painter().line_segment([c.right_top(), c.left_bottom()], line);
                }
                1 => {
                    ui.painter().rect_stroke(if maximized { c.shrink(1.0) } else { c }, 1, line, egui::StrokeKind::Middle);
                }
                _ => {
                    ui.painter().hline(c.x_range(), c.center().y, line);
                }
            }
            if b.clicked() {
                ctx.send_viewport_cmd(match i {
                    0 => ViewportCommand::Close,
                    1 => ViewportCommand::Maximized(!maximized),
                    _ => ViewportCommand::Minimized(true),
                });
            }
        }
    });
}

/// Without a Windows frame, the outer few pixels have to start a resize themselves.
fn resize_edges(ctx: &egui::Context) {
    use egui::{CursorIcon, ResizeDirection as D};
    let (at, pressed, still) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_pressed(), !i.viewport().maximized.unwrap_or(false)));
    let Some(p) = at.filter(|_| still) else { return };
    let r = ctx.content_rect();
    let near = |a: f32, b: f32| (a - b).abs() < 5.0;
    let (d, cursor) = match (near(p.x, r.left()), near(p.x, r.right()), near(p.y, r.top()), near(p.y, r.bottom())) {
        (true, _, true, _) => (D::NorthWest, CursorIcon::ResizeNwSe),
        (_, true, _, true) => (D::SouthEast, CursorIcon::ResizeNwSe),
        (_, true, true, _) => (D::NorthEast, CursorIcon::ResizeNeSw),
        (true, _, _, true) => (D::SouthWest, CursorIcon::ResizeNeSw),
        (true, ..) => (D::West, CursorIcon::ResizeHorizontal),
        (_, true, ..) => (D::East, CursorIcon::ResizeHorizontal),
        (_, _, true, _) => (D::North, CursorIcon::ResizeVertical),
        (.., true) => (D::South, CursorIcon::ResizeVertical),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if pressed {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(d));
    }
}

/// One right-aligned row. The outer row keeps it from taking all the height that is left.
fn right(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| ui.with_layout(Layout::right_to_left(Align::Center), add));
}

/// A click highlights one row, Ctrl adds or removes one, Shift takes a range. Checkmarked rows stay in.
fn click_row(selected: &mut HashSet<Uuid>, checked: &mut HashSet<Uuid>, shown: &[Uuid], anchor: &mut Option<Uuid>, id: Uuid, keys: Modifiers) {
    let place = |id| shown.iter().position(|&s| s == id);
    if let (true, Some(a), Some(b)) = (keys.shift, anchor.and_then(place), place(id)) {
        selected.clone_from(checked);
        selected.extend(&shown[a.min(b)..=a.max(b)]);
        return;
    }
    *anchor = Some(id);
    if !keys.ctrl {
        selected.clone_from(checked);
        selected.insert(id);
    } else if selected.remove(&id) {
        checked.remove(&id);
    } else {
        selected.insert(id);
    }
}

fn primary(ui: &mut Ui, enabled: bool, text: &str) -> egui::Response {
    ui.add_enabled(enabled, Button::new(RichText::new(text).font(strong(12.5)).color(pal().on_accent)).fill(pal().accent))
}

fn small(text: impl Into<String>) -> RichText {
    RichText::new(text).small().color(pal().muted)
}

fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::from(if n < 0 { "-" } else { "" });
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn ago(t: Option<chrono::DateTime<Utc>>) -> String {
    let Some(t) = t else { return "never".into() };
    let d = Utc::now() - t;
    match (d.num_days(), d.num_hours(), d.num_minutes()) {
        (days, ..) if days >= 1 => format!("{days}d ago"),
        (_, h, _) if h >= 1 => format!("{h}h ago"),
        (_, _, m) if m >= 1 => format!("{m}m ago"),
        _ => "just now".into(),
    }
}

fn status_color(s: Status) -> Color32 {
    match s {
        Status::Valid => GREEN,
        Status::Banned => DARK_RED,
        Status::Expired => RED,
        Status::Error => AMBER,
        Status::Unknown => GREY,
    }
}

fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, color);
}

fn group_picker(ui: &mut Ui, groups: &[String], group: &mut String) {
    ui.horizontal(|ui| {
        let l = ui.label("Group");
        ui.add(TextEdit::singleline(group).desired_width(180.0)).labelled_by(l.id);
        ui.menu_button("Choose", |ui| {
            for g in groups {
                if ui.button(g).clicked() {
                    group.clone_from(g);
                    ui.close();
                }
            }
        });
    });
}

fn or_ungrouped(g: &str) -> String {
    if g.trim().is_empty() { UNGROUPED.into() } else { g.trim().into() }
}

pub struct Main {
    pub core: Arc<Core>,
    page: Page,
    /// Empty = all accounts.
    group: String,
    search: String,
    status: usize,
    dialog: Option<Dialog>,
    todo: Vec<Todo>,
    avatars: HashMap<i64, TextureHandle>,
    /// Game pictures by place id; None = asked for.
    game_icons: HashMap<i64, Option<TextureHandle>>,
    /// Where a shift-click range starts.
    anchor: Option<Uuid>,
    unlock: String,
    unlock_error: String,
    columns: usize,
    pictures: HashMap<u32, TextureHandle>,
    live: bool,
    /// The status text and when it appeared.
    said: (String, Instant),
    /// No normal Roblox install was found, so FFlags from here have no effect.
    no_flags: bool,
    preset: String,
    game_open: Option<i64>,
    /// The action a new hotkey is being picked for.
    picking: Option<&'static str>,
    altmanager: Option<(std::path::PathBuf, usize)>,
    /// The Usernames page: names to check, then what to search for, with digits and underscore for short names.
    names: String,
    find: (Find, bool, bool),
}

impl Main {
    fn new(core: Arc<Core>) -> Main {
        let st = core.lock();
        let group = st.settings.last_group.clone();
        let group = if st.groups().contains(&group) { group } else { String::new() };
        let altmanager = if st.vault.accounts().is_empty() { ops::altmanager_vault() } else { None };
        drop(st);
        Main {
            core,
            page: Page::Accounts,
            group,
            search: String::new(),
            status: 0,
            dialog: None,
            todo: vec![],
            avatars: HashMap::new(),
            game_icons: HashMap::new(),
            anchor: None,
            unlock: String::new(),
            unlock_error: String::new(),
            columns: 0,
            pictures: HashMap::new(),
            live: true,
            said: (String::new(), Instant::now()),
            no_flags: false,
            preset: String::new(),
            game_open: None,
            picking: None,
            altmanager,
            names: String::new(),
            find: (Find::Short(4), true, false),
        }
    }

    fn later(&mut self, f: impl FnOnce(&Arc<Core>) + 'static) {
        self.todo.push(Box::new(f));
    }

    fn show(&mut self, ui: &mut Ui) {
        let core = self.core.clone();
        let ctx = ui.ctx().clone();
        if ctx.input(|i| !i.events.is_empty()) {
            core.last_input.store(ops::now_secs(), Relaxed);
        }
        let mut st = core.lock();
        for (id, a) in std::mem::take(&mut st.avatars) {
            let image = egui::ColorImage::from_rgba_unmultiplied(a.size, &a.rgba);
            self.avatars.insert(id, ctx.load_texture("avatar", image, Default::default()));
        }
        for (id, a) in std::mem::take(&mut st.game_icons) {
            let image = egui::ColorImage::from_rgba_unmultiplied(a.size, &a.rgba);
            self.game_icons.insert(id, Some(ctx.load_texture("game", image, Default::default())));
        }
        for (pid, a) in std::mem::take(&mut st.pictures) {
            let Some(a) = a else {
                self.pictures.remove(&pid);
                continue;
            };
            let image = egui::ColorImage::from_rgba_unmultiplied(a.size, &a.rgba);
            match self.pictures.get_mut(&pid) {
                Some(t) => t.set(image, Default::default()),
                None => drop(self.pictures.insert(pid, ctx.load_texture("client", image, Default::default()))),
            }
        }
        let watching = self.page == Page::Monitor && self.live && !st.locked && !st.settings.streamer_mode;
        st.watching = watching.then(Instant::now);
        self.pictures.retain(|pid, _| watching && st.clients.iter().any(|c| c.pid == *pid));
        // Remembered for next time, but not the size it has while minimized or maximized.
        let size = ctx.input(|i| i.viewport().inner_rect.filter(|_| !i.viewport().maximized.unwrap_or(false)));
        if let Some(r) = size.filter(|r| r.width() > 300.0) {
            (st.settings.window_width, st.settings.window_height) = (r.width(), r.height());
        }

        // Panic key: closes every client at once, without asking, even when locked.
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Q)) {
            st.close_all();
        }
        if (self.page != Page::Tools || st.locked) && self.picking.take().is_some() {
            input::reload_hotkeys(false);
        }
        if st.locked {
            let needed = st.vault.has_password();
            if let Some(p) = password_screen(ui, "Locked", "Unlock", &mut self.unlock, &self.unlock_error, needed) {
                st.locked = !st.vault.verify(&p);
                self.unlock_error = if st.locked { "That password is wrong.".into() } else { String::new() };
            }
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::L)) {
            st.locked = true;
        }

        self.sidebar(ui, &mut st);
        self.status_bar(ui, &mut st);
        if !st.clients.is_empty() && self.page != Page::Monitor {
            self.clients(ui, &mut st);
        }
        if self.page == Page::Accounts {
            self.launch_bar(ui, &mut st);
        }
        let frame = Frame::new().fill(pal().bg).inner_margin(Margin::symmetric(14, 10));
        egui::CentralPanel::default().frame(frame).show(ui, |ui| match self.page {
            Page::Accounts => self.accounts(ui, &mut st),
            Page::Games => self.games(ui, &mut st),
            Page::Names => self.usernames(ui, &mut st),
            Page::Schedules => self.schedules(ui, &mut st),
            Page::Tools => self.tools(ui, &mut st),
            Page::Monitor => self.monitor(ui, &mut st),
            Page::Log => log_page(ui, &mut st),
            Page::Settings => self.settings(ui, &mut st),
        });

        if self.dialog.is_none() && !st.messages.is_empty() {
            self.dialog = Some(Dialog::Message(st.messages.remove(0)));
        }
        if self.dialog.is_none() && let Some(p) = st.payout.take() {
            let total = thousands(p.amount.saturating_mul(p.ids.len() as i64));
            let mut text = format!(
                "Pay {} Robux to each of {} account(s), {total} Robux in total, from group {}?\n\nThis spends real group funds and can't be undone.",
                thousands(p.amount), p.ids.len(), p.group
            );
            if let Some(f) = p.funds {
                text += &format!("\n\nThe group has {} Robux.", thousands(f));
            }
            if !p.skipped.is_empty() {
                text += &format!("\n\nCan't be paid, so skipped:\n{}", p.skipped.join("\n"));
            }
            self.dialog = Some(Dialog::Confirm { text, button: "Pay", run: Box::new(move |c| c.payout(p)) });
        }
        if self.dialog.is_none() && let Some(logins) = st.passwords.take() {
            let new = |user: &str| !st.vault.accounts().iter().any(|a| same(&a.username, user));
            let logins = logins.into_iter().map(|(u, p)| (new(&u), u, p)).collect();
            self.dialog = Some(Dialog::Passwords { logins, group: or_ungrouped(&self.group) });
        }
        if self.dialog.is_none() && let Some(u) = st.update.take() {
            let mut text = format!("Method {} is out. You have {}. Update now? Method restarts by itself.", u.version, env!("CARGO_PKG_VERSION"));
            if !st.clients.is_empty() {
                text += "\n\nYour Roblox clients stay open, but Method won't list or rejoin them afterwards.";
            }
            if !u.notes.is_empty() {
                text += &format!("\n\n{}", u.notes.chars().take(500).collect::<String>());
            }
            self.dialog = Some(Dialog::Confirm { text, button: "Update", run: Box::new(move |c| c.install_update(u)) });
        }
        if let Some(d) = self.dialog.take() {
            let next = self.show_dialog(&ctx, &mut st, d);
            self.dialog = self.dialog.take().or(next);
        }

        drop(st);
        for f in std::mem::take(&mut self.todo) {
            f(&core);
        }
    }

    // ---------- Frame around the pages ----------

    fn sidebar(&mut self, ui: &mut Ui, st: &mut State) {
        let frame = Frame::new().fill(pal().panel).inner_margin(Margin::symmetric(8, 10));
        egui::Panel::left("sidebar").frame(frame).exact_size(160.0).resizable(false).show(ui, |ui| {
            egui::Panel::bottom("nav").frame(Frame::new()).show_separator_line(false).show(ui, |ui| {
                ui.separator();
                let log = if st.unread > 0 { format!("Log ({})", st.unread) } else { "Log".into() };
                for (page, name) in [(Page::Games, "Games".into()), (Page::Names, "Usernames".into()), (Page::Schedules, "Schedules".into()), (Page::Tools, "Client tools".into()), (Page::Monitor, "Monitor".into()), (Page::Log, log), (Page::Settings, "Settings".into())] {
                    if nav_item(ui, self.page == page, &name, "").clicked() {
                        self.page = page;
                        self.no_flags = crate::launch::roblox_versions().is_empty();
                        if page == Page::Games {
                            self.later(Core::name_games);
                        }
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let on = &mut st.settings.streamer_mode;
                    if ui.toggle_value(on, "Hide names").on_hover_text("Masks usernames and IDs while you stream or share your screen").changed() {
                        st.settings.save();
                    }
                    if ui.button("Lock").on_hover_text("Ctrl+L").clicked() {
                        st.locked = true;
                    }
                });
            });

            ScrollArea::vertical().show(ui, |ui| {
                let on = self.page == Page::Accounts;
                if nav_item(ui, on && self.group.is_empty(), "All accounts", &st.vault.accounts().len().to_string()).clicked() {
                    (self.page, self.group) = (Page::Accounts, String::new());
                }
                for g in st.groups() {
                    let count = st.in_group(&g).len().to_string();
                    let r = nav_item(ui, on && same(&self.group, &g), &g, &count);
                    if r.clicked() {
                        (self.page, self.group) = (Page::Accounts, g.clone());
                    }
                    if !same(&g, UNGROUPED) {
                        r.context_menu(|ui| self.group_menu(ui, &g));
                    }
                }
                if ui.add(Button::new(RichText::new("New group").color(pal().muted)).frame(false)).clicked() {
                    self.dialog = Some(Dialog::Prompt {
                        title: "New group".into(),
                        hint: "Group name",
                        text: String::new(),
                        check: group_name,
                        run: Box::new(|c, name| {
                            let mut st = c.lock();
                            if !st.groups().iter().any(|g| same(g, &name)) {
                                st.settings.custom_groups.push(name);
                                st.settings.save();
                            }
                        }),
                    });
                }
            });
        });
    }

    fn group_menu(&mut self, ui: &mut Ui, group: &str) {
        let old = group.to_owned();
        if ui.button("Rename…").clicked() {
            self.dialog = Some(Dialog::Prompt {
                title: format!("Rename '{old}'"),
                hint: "Group name",
                text: old.clone(),
                check: group_name,
                run: Box::new(move |c, new| rename_group(&mut c.lock(), &old, Some(&new))),
            });
            self.group.clear();
        } else if ui.button("Delete…").clicked() {
            self.dialog = Some(Dialog::Confirm {
                text: format!("Delete the group '{old}'? Its accounts move to {UNGROUPED}."),
                button: "Delete group",
                run: Box::new(move |c| rename_group(&mut c.lock(), &old, None)),
            });
            self.group.clear();
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, st: &mut State) {
        // Messages go away by themselves, but progress stays for as long as the job runs.
        const SHOWN: Duration = Duration::from_secs(6);
        if st.job.is_some() || st.status != self.said.0 {
            self.said = (st.status.clone(), Instant::now());
        } else if self.said.1.elapsed() >= SHOWN {
            st.status.clear();
            self.said.0.clear();
        }
        if st.job.is_none() && st.status.is_empty() {
            return;
        }
        ui.ctx().request_repaint_after(SHOWN);
        let frame = Frame::new().fill(pal().panel).inner_margin(Margin::symmetric(14, 4));
        egui::Panel::bottom("status").frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                if st.job.is_some() {
                    ui.spinner();
                    if ui.small_button("Cancel").clicked() {
                        self.core.cancel_job.store(true, Relaxed);
                    }
                }
                ui.add(egui::Label::new(small(st.status.replace('\n', " "))).truncate());
            });
        });
    }

    fn clients(&mut self, ui: &mut Ui, st: &mut State) {
        let frame = Frame::new().fill(pal().panel).inner_margin(Margin::symmetric(14, 14));
        egui::Panel::right("clients").frame(frame).exact_size(200.0).resizable(false).show(ui, |ui| {
            ui.label(RichText::new(format!("{} running", st.clients.len())).font(strong(13.5)));
            ui.horizontal(|ui| {
                if ui.button("Arrange").on_hover_text("Tile the game windows").clicked() {
                    let n = self.columns;
                    self.later(move |c| c.arrange(n));
                }
                ui.add(DragValue::new(&mut self.columns).range(0..=12).custom_formatter(|n, _| match n as usize {
                    0 => "auto".into(),
                    n => format!("{n} wide"),
                }));
            });
            ui.separator();
            let mut close = None;
            ScrollArea::vertical().max_height(ui.available_height() - 40.0).show(ui, |ui| {
                for c in &st.clients {
                    ui.horizontal(|ui| {
                        dot(ui, GREEN);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Close").clicked() {
                                close = Some(c.pid);
                            }
                            let mins = (Utc::now() - c.started).num_minutes();
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(st.label(c.id)).truncate()).on_hover_text(format!("Open {mins} min, PID {}", c.pid));
                            });
                        });
                    });
                }
            });
            if let Some(pid) = close {
                st.close_client(pid);
            }
            if ui.button("Close all…").on_hover_text("Ctrl+Shift+Q closes them without asking").clicked() {
                self.dialog = Some(Dialog::Confirm {
                    text: format!("Close all {} Roblox clients?", st.clients.len()),
                    button: "Close all",
                    run: Box::new(|c| {
                        let mut st = c.lock();
                        for pid in st.clients.iter().map(|c| c.pid).collect::<Vec<_>>() {
                            st.close_client(pid);
                        }
                    }),
                });
            }
        });
    }

    fn launch_bar(&mut self, ui: &mut Ui, st: &mut State) {
        let frame = Frame::new().fill(pal().panel).inner_margin(Margin::symmetric(14, 9));
        egui::Panel::bottom("launch").frame(frame).show(ui, |ui| {
            if st.panel.server_fields {
                ui.horizontal(|ui| {
                    let wide = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
                    for (hint, text) in [
                        ("Job ID (one specific server)", &mut st.panel.job_id),
                        ("Private server link code", &mut st.panel.link_code),
                    ] {
                        ui.add_sized([wide, 22.0], TextEdit::singleline(text).hint_text(hint));
                    }
                });
            }
            ui.horizontal(|ui| {
                let picked = st.selected.len();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if st.launching {
                        if ui.button("Stop launching").clicked() {
                            self.core.cancel_launch.store(true, Relaxed);
                        }
                        ui.spinner();
                    } else {
                        let text = if picked == 0 { "Launch".into() } else { format!("Launch {picked}") };
                        if primary(ui, picked > 0, &text).on_disabled_hover_text("Select accounts first").clicked() {
                            let ids = self.in_view_order(st, true);
                            self.later(move |c| c.launch(ids));
                        }
                    }
                    ui.add(DragValue::new(&mut st.panel.stagger).range(0..=600).suffix("s apart"))
                        .on_hover_text("Time between one launch and the next");
                    ui.menu_button("Server", |ui| {
                        let place = parse_link(&st.panel.game).place_id;
                        let needs_game = "Enter a place ID or game link first";
                        if ui.add_enabled(place.is_some(), Button::new("Browse servers…")).on_disabled_hover_text(needs_game).clicked() {
                            let place = place.unwrap_or(0);
                            self.dialog = Some(Dialog::Servers { place });
                            self.later(move |c| c.load_servers(place, String::new()));
                        }
                        if ui.add_enabled(place.is_some(), Button::new("Pick a random server")).on_disabled_hover_text(needs_game).clicked() {
                            self.later(move |c| c.random_server(place.unwrap_or(0)));
                        }
                        if ui.button("Follow a player…").clicked() {
                            self.dialog = Some(Dialog::Prompt {
                                title: "Follow a player".into(),
                                hint: "Their Roblox username",
                                text: String::new(),
                                check: |_| None,
                                run: Box::new(Core::follow),
                            });
                        }
                        ui.separator();
                        ui.checkbox(&mut st.panel.server_fields, "Enter a server ID or private server code");
                    });
                    self.presets(ui, st);
                    let edit = TextEdit::singleline(&mut st.panel.game).hint_text("Place ID, game link or private server link");
                    if ui.add_sized([ui.available_width(), 24.0], edit).changed() {
                        st.panel.access_code.clear(); // only presets set it, and it has no box of its own
                    }
                });
            });
        });
    }

    fn presets(&mut self, ui: &mut Ui, st: &mut State) {
        let g = &st.panel;
        let loaded = |p: &&Preset| {
            [&p.game, &p.job_id, &p.private_server_access_code, &p.private_server_link_code] == [&g.game, &g.job_id, &g.access_code, &g.link_code]
        };
        // Two presets can hold the same game, so the one picked goes first.
        let all = &st.settings.presets;
        let on = all.iter().filter(loaded).find(|p| p.name == self.preset).or_else(|| all.iter().find(loaded));
        let label = on.map_or("Presets".into(), |p| {
            let short: String = p.name.chars().take(20).collect();
            format!("Preset: {short}{}", if short == p.name { "" } else { "…" })
        });
        ui.menu_button(label, |ui| {
            for p in &st.settings.presets {
                if ui.selectable_label(self.preset == p.name, &p.name).clicked() {
                    self.preset.clone_from(&p.name);
                    st.panel.game.clone_from(&p.game);
                    st.panel.job_id.clone_from(&p.job_id);
                    st.panel.access_code.clone_from(&p.private_server_access_code);
                    st.panel.link_code.clone_from(&p.private_server_link_code);
                    st.panel.server_fields = [&p.job_id, &p.private_server_link_code].iter().any(|s| !s.is_empty());
                    ui.close();
                }
            }
            if !st.settings.presets.is_empty() {
                ui.separator();
            }
            if ui.add_enabled(!st.panel.game.trim().is_empty(), Button::new("Save this game…")).clicked() {
                let p = st.panel.clone();
                self.dialog = Some(Dialog::Prompt {
                    title: "Save preset".into(),
                    hint: "Preset name",
                    text: self.preset.clone(),
                    check: |_| None,
                    run: Box::new(move |c, name| {
                        let mut st = c.lock();
                        st.settings.presets.retain(|x| !same(&x.name, &name));
                        st.settings.presets.push(Preset {
                            name,
                            game: p.game,
                            job_id: p.job_id,
                            private_server_access_code: p.access_code,
                            private_server_link_code: p.link_code,
                        });
                        st.settings.save();
                    }),
                });
            }
            let known = st.settings.presets.iter().any(|p| p.name == self.preset);
            if known && ui.button(format!("Delete '{}'", self.preset)).clicked() {
                st.settings.presets.retain(|p| p.name != self.preset);
                st.settings.save();
                self.preset.clear();
            }
        });
    }

    // ---------- Accounts ----------

    /// The accounts on show, filtered and sorted. `selected` keeps every selected one, on show or not.
    fn in_view_order(&self, st: &State, selected: bool) -> Vec<Uuid> {
        let q = self.search.trim().to_lowercase();
        let has = |s: &str| s.to_lowercase().contains(&q);
        let shown = |a: &&Account| {
            if selected {
                return st.selected.contains(&a.id);
            }
            let status = match a.status {
                Status::Valid => 1,
                Status::Expired => 2,
                Status::Banned => 3,
                _ => 4,
            };
            (self.group.is_empty() || same(&a.group, &self.group))
                && (self.status == 0 || self.status == status)
                && (q.is_empty()
                    || has(&a.username)
                    || has(&a.alias)
                    || has(&a.notes)
                    || has(&a.game_override)
                    || a.tags.iter().any(|t| has(t))
                    || a.user_id.to_string().contains(&q))
        };
        let mut v: Vec<&Account> = st.vault.accounts().iter().filter(shown).collect();
        let name = |a: &&Account| a.label().to_lowercase();
        match st.settings.sort_mode.as_str() {
            _ if st.settings.manual_order => v.sort_by_key(|a| a.sort_order),
            "Name" => v.sort_by_key(name),
            "Robux (high)" => v.sort_by_key(|a| Reverse(a.robux)),
            "Robux (low)" => v.sort_by_key(|a| a.robux),
            "Newest" => v.sort_by_key(|a| Reverse(a.added)),
            "Oldest" => v.sort_by_key(|a| a.added),
            "Status" => v.sort_by_key(|a| (a.status as u8, name(a))),
            _ => v.sort_by_key(|a| (!a.favorite, a.group.to_lowercase(), name(a))),
        }
        v.into_iter().map(|a| a.id).collect()
    }

    /// Cookies or user:pass lines pasted onto the account list open the matching import window.
    fn paste_accounts(&mut self, ctx: &egui::Context) {
        let pasted = ctx.input(|i| i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.clone()) } else { None }));
        let Some(text) = pasted else { return };
        let group = or_ungrouped(&self.group);
        if text.lines().any(|l| normalize_cookie(l).is_some()) {
            self.dialog = Some(Dialog::Import { text, group });
        } else if !ops::parse_logins(&text).is_empty() {
            self.dialog = Some(Dialog::Bulk { text, group, delay: 2 });
        } else {
            self.later(|c| c.lock().status = "Click a text box first, then paste. Only cookies or user:pass lines can be pasted here.".into());
        }
    }

    fn accounts(&mut self, ui: &mut Ui, st: &mut State) {
        let typing = ui.memory(|m| m.focused().is_some());
        if self.dialog.is_none() && !typing {
            self.paste_accounts(ui.ctx());
        }
        if st.vault.accounts().is_empty() {
            return self.empty(ui);
        }
        let shown = self.in_view_order(st, false);

        ui.horizontal(|ui| {
            ui.heading(if self.group.is_empty() { "All accounts" } else { &self.group });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.add_menu(ui);
                ui.menu_button("Tools", |ui| {
                    let all = st.in_group("");
                    if ui.button("Check every account").clicked() {
                        self.later(move |c| c.check(all));
                    }
                    if ui.button("Log in to expired accounts…").clicked() {
                        let expired = |a: &&Account| a.status == Status::Expired && !a.encrypted_password.is_empty();
                        let ids: Vec<Uuid> = st.vault.accounts().iter().filter(expired).map(|a| a.id).collect();
                        self.dialog = Some(if ids.is_empty() {
                            Dialog::Message("No expired accounts have a saved password.".into())
                        } else {
                            Dialog::Confirm {
                                text: format!("Log in to {} expired account(s)? A window opens for each. Solve any puzzle it shows.", ids.len()),
                                button: "Log in",
                                run: Box::new(move |c| c.relogin(ids)),
                            }
                        });
                    }
                    ui.separator();
                    if ui.button("Move permanent bans to Banned").clicked() {
                        self.later(|c| c.sweep_banned(false));
                    }
                    if ui.button("Remove permanent bans…").clicked() {
                        self.dialog = Some(Dialog::Confirm {
                            text: "Remove every permanently banned account from Method? Temporary bans are kept. This also deletes their saved logins.".into(),
                            button: "Remove them",
                            run: Box::new(|c| c.sweep_banned(true)),
                        });
                    }
                });
                let r = ui.add(TextEdit::singleline(&mut self.search).hint_text("Search").desired_width(180.0))
                    .on_hover_text("Name, note, tag, game or user ID (Ctrl+F)");
                if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::F)) {
                    r.request_focus();
                }
            });
        });

        let row = Layout::left_to_right(Align::Center).with_main_wrap(!st.selected.is_empty());
        ui.allocate_ui_with_layout(vec2(ui.available_width(), ui.spacing().interact_size.y), row, |ui| {
            if st.selected.is_empty() {
                ui.scope(|ui| {
                    let v = &mut ui.visuals_mut().selection;
                    (v.bg_fill, v.stroke.color) = (pal().accent, pal().on_accent);
                    for (i, name) in STATUSES.iter().enumerate() {
                        ui.selectable_value(&mut self.status, i, *name);
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut sort = if st.settings.manual_order { "Manual".into() } else { st.settings.sort_mode.clone() };
                    let before = sort.clone();
                    ComboBox::from_id_salt("sort").selected_text(format!("Sort: {sort}")).show_ui(ui, |ui| {
                        for s in SORTS {
                            ui.selectable_value(&mut sort, s.into(), s);
                        }
                    });
                    if sort != before {
                        st.settings.manual_order = sort == "Manual";
                        if sort != "Manual" {
                            st.settings.sort_mode = sort;
                        }
                        st.settings.save();
                    }
                    let robux: i64 = shown.iter().filter_map(|&id| st.vault.get(id)?.robux).sum();
                    let text = small(format!("{} shown, {} Robux", shown.len(), thousands(robux)));
                    if ui.available_width() > 150.0 {
                        ui.label(text);
                    }
                });
            } else {
                ui.label(RichText::new(format!("{} selected", st.selected.len())).font(strong(12.5)));
                let ids = self.in_view_order(st, true);
                if ui.button("Check").clicked() {
                    let ids = ids.clone();
                    self.later(move |c| c.check(ids));
                }
                if ui.button("Log in again").clicked() {
                    let ids = ids.clone();
                    self.later(move |c| c.relogin(ids));
                }
                if ui.button("Open browser").clicked() {
                    self.open_browsers(ids.clone());
                }
                if ui.button("Find a game").clicked() {
                    self.game_icons.clear();
                    self.dialog = Some(Dialog::FindGame { text: String::new(), list: 0 });
                    self.later(|c| c.find_games(String::new()));
                }
                ui.menu_button("More", |ui| self.account_menu(ui, st, &ids, ids[0]));
                if ui.button("Remove…").clicked() {
                    self.confirm_remove(ids);
                }
                if ui.button("Clear").clicked() {
                    st.selected.clear();
                    st.checked.clear();
                }
            }
        });
        ui.add_space(4.0);

        if self.dialog.is_none() && !typing && ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::A)) {
            st.selected.extend(&shown);
        }
        Frame::new().fill(pal().panel).corner_radius(6).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| self.table(ui, st, &shown));
    }

    fn table(&mut self, ui: &mut Ui, st: &mut State, shown: &[Uuid]) {
        let mut clicked: Option<(Uuid, Modifiers)> = None;
        let mut ticked: Option<(Uuid, bool)> = None;
        let mut all = !shown.is_empty() && shown.iter().all(|id| st.checked.contains(id));
        let mut toggle_all = false;
        let v = ui.visuals_mut();
        v.widgets.inactive.bg_stroke.color = pal().muted; // checkboxes
        v.widgets.noninteractive.bg_stroke.color = Color32::TRANSPARENT; // no lines between columns
        TableBuilder::new(ui)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .auto_shrink(false)
            .column(Column::exact(24.0))
            .column(Column::remainder().at_least(120.0).clip(true))
            .column(Column::initial(80.0).resizable(true).clip(true))
            .column(Column::initial(62.0).resizable(true).clip(true))
            .column(Column::initial(46.0).resizable(true).clip(true))
            .column(Column::initial(80.0).resizable(true).clip(true))
            .column(Column::initial(84.0).resizable(true).clip(true))
            .header(24.0, |mut h| {
                h.col(|ui| {
                    let r = ui.checkbox(&mut all, "").on_hover_text("Select all shown (Ctrl+A)");
                    r.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, all, "Select all shown"));
                    toggle_all = r.changed();
                });
                for name in ["Account", "Status", "Robux", "Age", "Group", "Game / note"] {
                    h.col(|ui| {
                        ui.label(small(name));
                    });
                }
            })
            .body(|body| {
                body.rows(38.0, shown.len(), |mut row| {
                    let id = shown[row.index()];
                    let Some(a) = st.vault.get(id).cloned() else { return };
                    let mut on = st.checked.contains(&id);
                    row.set_selected(st.selected.contains(&id));
                    row.col(|ui| {
                        let r = ui.checkbox(&mut on, "");
                        r.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, format!("Select {}", st.label(id))));
                        if r.changed() {
                            ticked = Some((id, on));
                        }
                    });
                    row.col(|ui| self.name_cell(ui, st, &a));
                    row.col(|ui| {
                        dot(ui, status_color(a.status));
                        ui.label(a.status_text()).on_hover_text(format!("Checked {}", ago(a.last_validated)));
                    });
                    row.col(|ui| {
                        ui.label(a.robux.map_or("–".into(), thousands));
                    });
                    row.col(|ui| {
                        let days = a.created.map(|c| (Utc::now() - c).num_days());
                        ui.label(days.map_or("–".into(), |d| if d >= 365 { format!("{:.1}y", d as f64 / 365.0) } else { format!("{d}d") }));
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(&a.group).truncate());
                    });
                    row.col(|ui| {
                        let tags = a.tags.iter().map(|t| format!("#{t}")).collect::<Vec<_>>().join(" ");
                        let text = [a.game_override.as_str(), &a.notes, &tags].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                        ui.add(egui::Label::new(RichText::new(&text).color(pal().muted)).truncate()).on_hover_text(text);
                    });
                    let r = row.response();
                    if r.clicked() {
                        clicked = Some((id, r.ctx.input(|i| i.modifiers)));
                    }
                    r.context_menu(|ui| {
                        // Right-clicking a selected account acts on the whole selection.
                        let ids = if st.selected.contains(&id) { self.in_view_order(st, true) } else { vec![id] };
                        self.account_menu(ui, st, &ids, id);
                    });
                });
            });

        if toggle_all {
            ticked = None;
            for &id in shown {
                if all { st.checked.insert(id) } else { st.checked.remove(&id) };
            }
            st.selected = st.checked.clone();
        }
        if let Some((id, on)) = ticked {
            if on { st.checked.insert(id) } else { st.checked.remove(&id) };
            st.selected = st.checked.clone();
        }
        if let Some((id, keys)) = clicked {
            click_row(&mut st.selected, &mut st.checked, shown, &mut self.anchor, id, keys);
        }
    }

    fn name_cell(&self, ui: &mut Ui, st: &State, a: &Account) {
        let (r, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
        // Pictures would give away who's who in streamer mode.
        match self.avatars.get(&a.user_id).filter(|_| !st.settings.streamer_mode) {
            Some(t) => {
                egui::Image::new((t.id(), r.size())).corner_radius(14).paint_at(ui, r);
            }
            None => {
                ui.painter().rect_filled(r, 14, pal().raised);
                let letter = a.label().chars().next().unwrap_or('?').to_uppercase().to_string();
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, letter, strong(13.5), pal().muted);
            }
        }
        let (kind, place) = st.presence.get(&a.user_id).cloned().unwrap_or_default();
        if let Some(color) = [None, Some(BLUE), Some(GREEN), Some(AMBER)].get(kind as usize).copied().flatten() {
            ui.painter().circle(r.right_bottom() - vec2(3.0, 3.0), 5.0, color, egui::Stroke::new(2.0, pal().panel));
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                if a.favorite {
                    ui.label(RichText::new("★").color(AMBER)).on_hover_text("Favourite");
                }
                ui.add(egui::Label::new(RichText::new(st.mask(a.label())).font(strong(12.5))).truncate());
                if a.premium == Some(true) {
                    ui.label(small("Premium"));
                }
                if !a.proxy.is_empty() {
                    ui.label(small("Proxy"));
                }
            });
            let sub = match (st.launch_text.get(&a.id), kind) {
                (Some(t), _) => t.clone(),
                (_, 1) => "Online".into(),
                (_, 2) if place.is_empty() => "In game".into(),
                (_, 2) => format!("In game: {place}"),
                (_, 3) => "In Studio".into(),
                _ => String::new(),
            };
            ui.add(egui::Label::new(small(sub)).truncate());
        });
    }

    fn empty(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.28);
            ui.heading("No accounts yet");
            ui.label(RichText::new("Log in to one, or bring in several at once.").color(pal().muted));
            ui.add_space(12.0);
            if let Some((path, n)) = self.altmanager.clone() {
                if primary(ui, true, &format!("Copy {n} accounts from AltManager")).clicked() {
                    self.later(move |c| c.import_vault(&path));
                }
                ui.label(small("AltManager keeps its own copy. Method restarts to load them."));
                ui.add_space(8.0);
            }
            self.add_menu(ui);
        });
    }

    fn add_menu(&mut self, ui: &mut Ui) {
        let text = RichText::new("Add accounts").font(strong(12.5)).color(pal().on_accent);
        let group = or_ungrouped(&self.group);
        egui::containers::menu::MenuButton::from_button(Button::new(text).fill(pal().accent)).ui(ui, |ui| {
            if ui.button("Log in with a browser").clicked() {
                let g = group.clone();
                self.later(move |c| c.browser_login(g));
            }
            if ui.button("Log in to several…").clicked() {
                self.dialog = Some(Dialog::Bulk { text: String::new(), group: group.clone(), delay: 2 });
            }
            if ui.button("Import browser passwords…").on_hover_text("The .csv file from Chrome, Edge, Firefox and other browsers").clicked() {
                self.later(Core::pick_passwords);
            }
            if ui.button("Import cookies…").clicked() {
                self.dialog = Some(Dialog::Import { text: String::new(), group: group.clone() });
            }
            if ui.button("Create new accounts…").clicked() {
                // An adult birthday, so the account isn't put into the under-13 experience.
                let year = Utc::now().year() - 20;
                self.dialog = Some(Dialog::Create { text: new_logins(1), count: 1, month: 1, day: 1, year, gender: "Female".into(), group: group.clone() });
            }
        });
    }

    fn open_browsers(&mut self, ids: Vec<Uuid>) {
        if ids.len() > 4 {
            let text = format!("Open {} browser windows, one per account?", ids.len());
            self.dialog = Some(Dialog::Confirm { text, button: "Open them", run: Box::new(move |c| c.open_browser(&ids)) });
        } else {
            self.later(move |c| c.open_browser(&ids));
        }
    }

    fn confirm_remove(&mut self, ids: Vec<Uuid>) {
        self.dialog = Some(Dialog::Confirm {
            text: format!("Remove {} account(s) from Method? Their saved logins are deleted. The Roblox accounts themselves aren't affected.", ids.len()),
            button: "Remove",
            run: Box::new(move |c| {
                let mut st = c.lock();
                st.vault.accounts_mut().retain(|a| !ids.contains(&a.id));
                st.selected.retain(|id| !ids.contains(id));
                st.checked.retain(|id| !ids.contains(id));
                st.save();
            }),
        });
    }

    /// Everything that can be done to `ids`. `first` supplies the starting text for edits.
    fn account_menu(&mut self, ui: &mut Ui, st: &mut State, ids: &[Uuid], first: Uuid) {
        let Some(a) = st.vault.get(first).cloned() else { return };
        let ids = ids.to_vec();
        let n = ids.len();
        let who = if n == 1 { st.label(first) } else { format!("{n} accounts") };
        ui.set_min_width(190.0);

        if ui.button("Open browser").clicked() {
            self.open_browsers(ids.clone());
        }
        if ui.button("Check").clicked() {
            let ids = ids.clone();
            self.later(move |c| c.check(ids));
        }
        if ui.button("Log in again").clicked() {
            let ids = ids.clone();
            self.later(move |c| c.relogin(ids));
        }
        if ui.button("Refresh Robux and Premium").clicked() {
            let ids = ids.clone();
            self.later(move |c| c.refresh_info(ids));
        }
        ui.separator();
        ui.menu_button("Copy", |ui| self.copy_menu(ui, st, &ids, first));
        ui.menu_button("Edit", |ui| {
            if ui.button(if a.favorite { "Remove from favourites" } else { "Add to favourites" }).clicked() {
                edit(st, &ids, |x| x.favorite = !a.favorite);
            }
            self.edit_prompt(ui, "Note…", format!("Note for {who}"), "Leave empty to clear", a.notes.clone(), |_| None, &ids, |x, v| x.notes = v.into());
            self.edit_prompt(ui, "Tags…", format!("Tags for {who}"), "Separate with commas", a.tags.join(", "), |_| None, &ids, |x, v| {
                x.tags = v.split(',').map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect();
                x.tags.dedup_by(|a, b| same(a, b));
            });
            self.edit_prompt(ui, "Group…", format!("Move {who} to a group"), "Group name", a.group.clone(), |_| None, &ids, |x, v| x.group = or_ungrouped(v));
            self.edit_prompt(ui, "Nickname…", format!("Nickname for {who}"), "Leave empty to use the username", a.alias.clone(), |_| None, &ids, |x, v| x.alias = v.into());
            self.edit_prompt(ui, "Proxy…", format!("Proxy for {who}"), "host:port, host:port:user:pass or socks5://…", a.proxy.clone(),
                |v| (!v.is_empty() && parse_proxy(v).is_none()).then_some("Use host:port, host:port:user:pass, or scheme://user:pass@host:port."),
                &ids, |x, v| x.proxy = v.into());
            if ui.add_enabled(n == 1, Button::new("2-step key…")).clicked() {
                self.dialog = Some(Dialog::Prompt {
                    title: format!("Authenticator key for {who}"),
                    hint: "Setup key from Roblox. Leave empty to remove",
                    text: String::new(),
                    check: |v| (!v.is_empty() && totp(v, 0).is_none()).then_some("That isn't a valid authenticator key."),
                    run: Box::new(move |c, v| {
                        let mut st = c.lock();
                        if let Err(e) = st.vault.set_secret(first, Secret::Totp, &v) {
                            st.messages.push(e);
                        }
                        st.save();
                    }),
                });
            }
            if st.settings.manual_order && n == 1 {
                ui.separator();
                for (name, step) in [("Move up", -1), ("Move down", 1)] {
                    if ui.button(name).clicked() {
                        self.nudge(st, first, step);
                    }
                }
            }
        });
        ui.menu_button("Game", |ui| {
            let place = parse_link(&st.panel.game).place_id;
            if ui.add_enabled(place.is_some(), Button::new("Always use the launch bar's game")).clicked() {
                let place = place.unwrap_or(0).to_string();
                edit(st, &ids, |x| x.game_override.clone_from(&place));
            }
            if ui.button("Go back to the shared game").clicked() {
                edit(st, &ids, |x| x.game_override.clear());
            }
        });
        ui.menu_button("Roblox", |ui| {
            if ui.button("Join a group…").clicked() {
                let ids = ids.clone();
                self.dialog = Some(Dialog::Prompt {
                    title: format!("Join a Roblox group with {who}"),
                    hint: "Group ID",
                    text: String::new(),
                    check: |v| v.parse::<i64>().map_or(true, |g| g <= 0).then_some("Enter the number from the group's link."),
                    run: Box::new(move |c, v| c.join_group(ids, v.parse().unwrap_or(0))),
                });
            }
            if ui.button("Redeem a promo code…").clicked() {
                let ids = ids.clone();
                self.dialog = Some(Dialog::Prompt {
                    title: format!("Redeem a code on {who}"),
                    hint: "Promo code",
                    text: String::new(),
                    check: |v| v.is_empty().then_some("Enter a code."),
                    run: Box::new(move |c, v| c.redeem(ids, v)),
                });
            }
            if ui.add_enabled(n == 1, Button::new("Wear an outfit…")).clicked() {
                self.dialog = Some(Dialog::Outfits { id: first });
                self.later(move |c| c.load_outfits(first));
            }
            if ui.button("Add email addresses…").clicked() {
                let names = ids.iter().filter_map(|&id| Some(format!("{}:", st.vault.get(id)?.username)));
                self.dialog = Some(Dialog::Emails { ids: ids.clone(), text: names.collect::<Vec<_>>().join("\n"), error: String::new() });
            }
            if ui.button("Pay Robux from a group…").clicked() {
                st.funds.clear();
                self.dialog = Some(Dialog::Payout { ids: ids.clone(), payer: first, group: String::new(), amount: 0 });
            }
        });
        ui.separator();
        if ui.button("Export logins…").clicked() {
            let ids = ids.clone();
            self.dialog = Some(Dialog::Confirm {
                text: format!("Save the usernames and passwords of {who} to a plain text file? Anyone who opens the file can read them."),
                button: "Choose a file",
                run: Box::new(move |c| c.export_logins(ids)),
            });
        }
        if ui.button("Remove…").clicked() {
            self.confirm_remove(ids);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn edit_prompt(&mut self, ui: &mut Ui, button: &str, title: String, hint: &'static str, text: String,
                   check: fn(&str) -> Option<&'static str>, ids: &[Uuid], set: fn(&mut Account, &str)) {
        if ui.button(button).clicked() {
            let ids = ids.to_vec();
            let run = Box::new(move |c: &Arc<Core>, v: String| edit(&mut c.lock(), &ids, |a| set(a, &v)));
            self.dialog = Some(Dialog::Prompt { title, hint, text, check, run });
        }
    }

    fn copy_menu(&mut self, ui: &mut Ui, st: &State, ids: &[Uuid], first: Uuid) {
        let mut copy = |ui: &mut Ui, name: &str, secret: bool, line: &dyn Fn(&Account) -> Option<String>| {
            if !ui.button(name).clicked() {
                return;
            }
            let lines: Vec<String> = ids.iter().filter_map(|&id| line(st.vault.get(id)?)).collect();
            if lines.is_empty() {
                self.dialog = Some(Dialog::Message("None of those accounts have a saved password.".into()));
                return;
            }
            let text = lines.join("\r\n");
            let run: Todo = Box::new(move |c| {
                c.copy(text, secret);
                c.lock().status = "Copied.".into();
            });
            if secret && st.settings.confirm_before_copy_password {
                self.dialog = Some(Dialog::Confirm { text: "Copy the password to the clipboard as plain text?".into(), button: "Copy", run });
            } else {
                self.todo.push(run);
            }
        };
        let password = |a: &Account| st.vault.secret(a, Secret::Password);
        copy(ui, "Username", false, &|a| Some(a.username.clone()));
        copy(ui, "Password", true, &password);
        copy(ui, "Username:password", true, &|a| Some(format!("{}:{}", a.username, password(a)?)));
        copy(ui, "User ID", false, &|a| Some(a.user_id.to_string()));
        copy(ui, "Profile link", false, &|a| Some(format!("https://www.roblox.com/users/{}/profile", a.user_id)));
        let has_key = st.vault.get(first).is_some_and(|a| !a.encrypted_totp_secret.is_empty());
        if ui.add_enabled(has_key, Button::new("2-step code")).clicked() {
            self.later(move |c| {
                if let Some(code) = c.code(first) {
                    c.copy(code, true);
                    c.lock().status = "Copied the 2-step code.".into();
                }
            });
        }
    }

    /// Swaps an account with its neighbour in the manual order, renumbering everyone.
    fn nudge(&mut self, st: &mut State, id: Uuid, step: isize) {
        let mut order: Vec<(i32, Uuid)> = st.vault.accounts().iter().map(|a| (a.sort_order, a.id)).collect();
        order.sort_by_key(|o| o.0);
        let Some(i) = order.iter().position(|o| o.1 == id) else { return };
        let Some(j) = i.checked_add_signed(step).filter(|&j| j < order.len()) else { return };
        order.swap(i, j);
        for (n, (_, id)) in order.into_iter().enumerate() {
            if let Some(a) = st.vault.get_mut(id) {
                a.sort_order = n as i32 * 10;
            }
        }
        st.save();
    }

    // ---------- Other pages ----------

    fn games(&mut self, ui: &mut Ui, st: &mut State) {
        ui.heading("Games you've launched");
        ui.add_space(6.0);
        if st.settings.game_history.is_empty() {
            ui.label(RichText::new("Nothing yet. Games show up here after you launch them.").color(pal().muted));
        }
        let mut remove = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for g in &st.settings.game_history {
                let secs: f64 = g.plays.iter().map(|p| p.seconds).sum();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 230.0).max(120.0));
                        let name = if g.name.is_empty() { format!("Place {}", g.place_id) } else { g.name.clone() };
                        ui.add(egui::Label::new(RichText::new(name).font(strong(14.0))).truncate());
                        ui.label(small(format!("{} launches, {} played, last {}", g.launch_count, hours(secs), ago(Some(g.last_played)))));
                    });
                    if ui.button("Use").on_hover_text("Put this game in the launch bar").clicked() {
                        st.panel.game = g.place_id.to_string();
                        st.panel.access_code.clear();
                        self.page = Page::Accounts;
                    }
                    let open = self.game_open == Some(g.place_id);
                    if ui.selectable_label(open, "Playtime").clicked() {
                        self.game_open = (!open).then_some(g.place_id);
                    }
                    if ui.button("Forget").clicked() {
                        remove = Some(g.place_id);
                    }
                });
                if self.game_open == Some(g.place_id) {
                    let mut plays: Vec<&Play> = g.plays.iter().collect();
                    plays.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
                    if plays.is_empty() {
                        ui.label(small("No finished sessions yet."));
                    }
                    for p in plays {
                        ui.label(small(format!("{}: {} over {} session(s)", st.mask(&p.username), hours(p.seconds), p.sessions)));
                    }
                }
                ui.separator();
            }
        });
        if let Some(id) = remove {
            st.settings.game_history.retain(|g| g.place_id != id);
            st.settings.save();
        }
    }

    fn schedules(&mut self, ui: &mut Ui, st: &mut State) {
        ui.horizontal(|ui| {
            ui.heading("Scheduled launches");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary(ui, true, "Add schedule").clicked() {
                    // Off until it has a game, so it can't fire half-filled.
                    st.settings.schedules.push(Schedule { enabled: false, ..Default::default() });
                    st.settings.save();
                }
            });
        });
        ui.label(RichText::new("Method has to be open at the time. Schedules use this PC's clock.").color(pal().muted));
        ui.add_space(8.0);
        let groups = st.groups();
        let (mut changed, mut remove) = (false, None);
        for (i, s) in st.settings.schedules.iter_mut().enumerate() {
            ui.push_id(s.id, |ui| {
                ui.horizontal(|ui| {
                    let valid = chrono::NaiveTime::parse_from_str(&s.time, "%H:%M").is_ok() && s.time.len() == 5;
                    let ready = valid && !s.game.trim().is_empty();
                    changed |= ui.add_enabled(ready || s.enabled, egui::Checkbox::new(&mut s.enabled, "On"))
                        .on_disabled_hover_text("Enter a game and a time like 18:30 first").changed();
                    let time = TextEdit::singleline(&mut s.time).desired_width(60.0).text_color(if valid { pal().text } else { RED });
                    if ui.add(time).on_hover_text("24-hour time, like 18:30").changed() {
                        s.last_fired.clear(); // a new time may still be due today
                        changed = true;
                    }
                    changed |= ui.checkbox(&mut s.daily, "Every day").changed();
                    let who = if s.group.is_empty() { "All accounts" } else { &s.group };
                    ComboBox::from_id_salt("group").selected_text(who).show_ui(ui, |ui| {
                        changed |= ui.selectable_value(&mut s.group, String::new(), "All accounts").changed();
                        for g in &groups {
                            changed |= ui.selectable_value(&mut s.group, g.clone(), g).changed();
                        }
                    });
                    changed |= ui.add(TextEdit::singleline(&mut s.game).hint_text("Place ID or link").desired_width(240.0)).changed();
                    if ui.button("Delete").clicked() {
                        remove = Some(i);
                    }
                });
            });
        }
        if let Some(i) = remove {
            st.settings.schedules.remove(i);
        }
        if changed || remove.is_some() {
            st.settings.save();
        }
    }

    fn tools(&mut self, ui: &mut Ui, st: &mut State) {
        ui.heading("Client tools");
        // Read before anything else sees it, or Space and Enter would press the focused button.
        if let Some(action) = self.picking {
            let pressed = ui.input_mut(|i| {
                let at = i.events.iter().position(|e| matches!(e, egui::Event::Key { pressed: true, .. }))?;
                match i.events.remove(at) {
                    egui::Event::Key { key, modifiers, .. } => Some((key, modifiers)),
                    _ => None,
                }
            });
            let new = pressed.and_then(|(key, m)| match key {
                Key::Escape => Some(None),
                Key::Backspace | Key::Delete => Some(Some(String::new())),
                _ => {
                    let held = [(m.ctrl, "Ctrl+"), (m.alt, "Alt+"), (m.shift, "Shift+")];
                    let keys = held.iter().filter(|h| h.0).map(|h| h.1).collect::<String>() + key.name();
                    input::parse_keys(&keys).map(|_| Some(keys))
                }
            });
            if let Some(new) = new {
                if let Some(keys) = new {
                    st.settings.tools.set_keys(action, keys);
                    st.settings.save();
                }
                self.picking = None;
                self.later(|_| input::reload_hotkeys(false));
            }
        }

        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let muted = |ui: &mut Ui, text: &str| ui.label(RichText::new(text).color(pal().muted));
            let t = &mut st.settings.tools;
            let mut saved = false;

            section(ui, "Max alts");
            muted(ui, "Only the client you're looking at runs at full speed. The others wait in the background and use much less CPU and memory.");
            saved |= ui.checkbox(&mut t.max_alts, "Turn on Max alts").changed();
            saved |= number(ui, "Clean the memory of background clients every", &mut t.max_alts_trim_minutes, 0..=120, "minutes (0 = never)");

            section(ui, "Memory");
            let (used, free) = crate::memory::status();
            ui.label(format!("{used}% in use, {free:.1} GB free"));
            ui.horizontal(|ui| {
                if ui.button("Clean clients").on_hover_text("Takes back memory your Roblox clients aren't using right now").clicked() {
                    self.later(|c| c.clean_memory(false));
                }
                if ui.button("Deep clean (admin)").on_hover_text("Also clears Windows' own caches. Windows asks for permission first.").clicked() {
                    self.later(|c| c.clean_memory(true));
                }
            });
            saved |= ui.checkbox(&mut t.auto_ram_clean, "Clean by itself when memory is nearly full").changed();
            if t.auto_ram_clean {
                saved |= number(ui, "Nearly full means", &mut t.ram_clean_percent, 50..=99, "% in use (cleans at most every 5 minutes)");
            }

            section(ui, "Anti-AFK");
            muted(ui, "Roblox kicks you after about 20 idle minutes. This brings each client to the front for a moment, gives it one small input, and puts your window back. Some games ban this, so use it at your own risk.");
            saved |= ui.checkbox(&mut t.anti_afk, "Keep clients from going idle").changed();
            if t.anti_afk {
                saved |= number(ui, "Every", &mut t.anti_afk_minutes, 1..=19, "minutes");
                ui.horizontal(|ui| {
                    ui.label("With a");
                    for (mode, name) in [("Mouse nudge", "mouse nudge"), ("Jump", "jump")] {
                        saved |= ui.radio_value(&mut t.anti_afk_mode, mode.into(), name).changed();
                    }
                });
            }

            section(ui, "Macro");
            muted(ui, "Records your mouse and keyboard and plays it back into whatever window is in front. It records every key, so don't type passwords while it's on. Macros can break Roblox's or a game's rules.");
            let (recording, count, length) = {
                let m = input::MACRO.lock().unwrap();
                (m.recording.is_some(), m.events.len(), m.events.last().map_or(0, |e| e.t))
            };
            let playing = input::PLAYING.load(Relaxed);
            ui.horizontal(|ui| {
                if ui.add_enabled(!playing, Button::new(if recording { "Stop recording" } else { "Record" })).clicked() {
                    self.later(|_| input::toggle_recording());
                }
                if ui.add_enabled(!recording && (playing || count > 0), Button::new(if playing { "Stop playing" } else { "Play" })).clicked() {
                    self.later(Core::play_macro);
                }
                if ui.add_enabled(!recording && count > 0, Button::new("Save…")).clicked() {
                    self.later(Core::save_macro);
                }
                if ui.add_enabled(!recording && !playing, Button::new("Load…")).clicked() {
                    self.later(Core::load_macro);
                }
                match (recording, playing, count) {
                    (true, ..) => {
                        dot(ui, RED);
                        ui.label("Recording")
                    }
                    (_, true, _) => ui.label("Playing"),
                    (_, _, 0) => ui.label(RichText::new("Nothing recorded").color(pal().muted)),
                    _ => ui.label(RichText::new(format!("{count} inputs, {:.1} s", length as f64 / 1000.0)).color(pal().muted)),
                };
            });
            ui.horizontal(|ui| {
                saved |= number(ui, "Play it", &mut t.macro_loops, 0..=100_000, "times (0 = until stopped)");
                let l = ui.label("Speed");
                saved |= ui.add(DragValue::new(&mut t.macro_speed).range(0.1..=10.0).speed(0.05).suffix("x")).labelled_by(l.id).changed();
            });

            section(ui, "Setups");
            muted(ui, "A setup remembers which accounts are open, their games, servers and windows, and the switches on this page.");
            let mut delete = None;
            for s in &t.setups {
                ui.horizontal(|ui| {
                    if ui.button("Run").clicked() {
                        let name = s.name.clone();
                        self.later(move |c| c.run_setup(&name));
                    }
                    if ui.button("Delete").clicked() {
                        delete = Some(s.name.clone());
                    }
                    ui.label(&s.name);
                    ui.label(small(format!("{} client(s)", s.accounts.len())));
                });
            }
            if let Some(name) = delete {
                self.dialog = Some(Dialog::Confirm {
                    text: format!("Delete the setup '{name}'? The accounts stay."),
                    button: "Delete",
                    run: Box::new(move |c| {
                        let mut st = c.lock();
                        let t = &mut st.settings.tools;
                        t.setups.retain(|s| s.name != name);
                        if t.startup_setup == name {
                            t.startup_setup.clear();
                        }
                        st.settings.save();
                    }),
                });
            }
            let any = !st.clients.is_empty();
            if ui.add_enabled(any, Button::new("Save what's open…")).on_disabled_hover_text("Launch the clients you want in the setup first").clicked() {
                self.dialog = Some(Dialog::Prompt {
                    title: "Save setup".into(),
                    hint: "Setup name",
                    text: String::new(),
                    check: |_| None,
                    run: Box::new(|c, name| c.save_setup(name)),
                });
            }
            if !t.setups.is_empty() {
                ui.horizontal(|ui| {
                    let l = ui.label("When Method opens, run");
                    let shown = if t.startup_setup.is_empty() { "nothing" } else { &t.startup_setup }.to_owned();
                    ComboBox::from_id_salt("startup").selected_text(shown).show_ui(ui, |ui| {
                        saved |= ui.selectable_value(&mut t.startup_setup, String::new(), "nothing").changed();
                        for s in &t.setups {
                            saved |= ui.selectable_value(&mut t.startup_setup, s.name.clone(), &s.name).changed();
                        }
                    }).response.labelled_by(l.id);
                });
            }

            section(ui, "Game windows");
            saved |= ui.checkbox(&mut t.borderless, "Remove the title bar and border").changed();
            saved |= ui.checkbox(&mut t.rename_windows, "Name each window after its account").changed();
            saved |= ui.checkbox(&mut t.allow_small_windows, "Allow windows smaller than Roblox's 800 x 600").changed();
            saved |= number(ui, "Gap when arranging", &mut t.layout_gap, 0..=60, "pixels");
            if !t.pinned.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(format!("{} window(s) pinned in place", t.pinned.len()));
                    if ui.button("Unpin all").clicked() {
                        t.pinned.clear();
                        saved = true;
                    }
                });
            }

            section(ui, "Limits");
            saved |= number(ui, "Run at most", &mut t.max_clients, 0..=200, "clients (0 = no limit)");
            if t.max_clients > 0 {
                saved |= ui.checkbox(&mut t.auto_close_previous, "Close the oldest clients to make room").changed();
            }
            saved |= number(ui, "Rejoin a crashing client", &mut t.rejoin_max_attempts, 1..=50, "times");
            saved |= number(ui, "within", &mut t.rejoin_window_minutes, 1..=120, "minutes,");
            saved |= number(ui, "then stop for", &mut t.rejoin_cooldown_minutes, 1..=240, "minutes");
            if !st.settings.auto_rejoin {
                muted(ui, "Rejoining is off. Turn it on under Settings.");
            }

            section(ui, "Graphics");
            muted(ui, "Used by clients you launch from now on. Roblox only allows some of these, so a few may do nothing.");
            if self.no_flags {
                ui.label(RichText::new(NO_FLAGS).color(AMBER));
            }
            let g = &mut t.graphics;
            let mut graphics = ui.checkbox(&mut g.enabled, "Change Roblox's graphics").changed();
            if g.enabled {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Start from");
                    for (name, fps, quality, aa, textures, plain, sky) in [
                        ("Potato", 15, "1", "Off", "Low", true, true),
                        ("Low", 30, "3", "Off", "Low", true, false),
                        ("Balanced", 60, "5", "2x", "Medium", false, false),
                        ("High", 144, "8", "4x", "High", false, false),
                        ("Ultra", 0, "10", "8x", "High", false, false),
                    ] {
                        if ui.button(name).clicked() {
                            *g = Graphics {
                                enabled: true,
                                fps_cap: fps,
                                quality: quality.into(),
                                anti_aliasing: aa.into(),
                                textures: textures.into(),
                                graphics_api: g.graphics_api.clone(),
                                no_grass: plain,
                                gray_sky: sky,
                                no_shadows: plain,
                            };
                            graphics = true;
                        }
                    }
                });
                graphics |= number(ui, "Cap FPS at", &mut g.fps_cap, 0..=1000, "(0 = Roblox's own)");
                egui::Grid::new("graphics").num_columns(2).spacing(vec2(18.0, 5.0)).show(ui, |ui| {
                    graphics |= choice(ui, "Quality", &mut g.quality, &["Auto", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10"]);
                    graphics |= choice(ui, "Smooth edges", &mut g.anti_aliasing, &["Auto", "Off", "2x", "4x", "8x"]);
                    graphics |= choice(ui, "Textures", &mut g.textures, &["Auto", "Low", "Medium", "High"]);
                    graphics |= choice(ui, "Draw with", &mut g.graphics_api, &["Auto", "Direct3D 11", "Vulkan", "OpenGL"]);
                });
                graphics |= ui.checkbox(&mut g.no_grass, "No grass").changed();
                graphics |= ui.checkbox(&mut g.gray_sky, "Gray sky").changed();
                graphics |= ui.checkbox(&mut g.no_shadows, "No shadows").changed();
            }
            if graphics {
                saved = true;
                self.later(|c| c.sync_flags());
            }

            section(ui, "Discord profile");
            muted(ui, "Shows how many clients you're running on your Discord profile, where other people can see it. Needs an Application ID, free from discord.com/developers.");
            saved |= ui.checkbox(&mut t.discord_rpc, "Show it on my profile").changed();
            if t.discord_rpc {
                ui.horizontal(|ui| {
                    let l = ui.label("Application ID");
                    saved |= ui.add(TextEdit::singleline(&mut t.discord_app_id).desired_width(180.0)).labelled_by(l.id).changed();
                    let l = ui.label("as");
                    ComboBox::from_id_salt("activity").selected_text(&t.discord_activity_type).show_ui(ui, |ui| {
                        for kind in ["Watching", "Playing", "Competing"] {
                            saved |= ui.selectable_value(&mut t.discord_activity_type, kind.into(), kind).changed();
                        }
                    }).response.labelled_by(l.id);
                });
                saved |= ui.checkbox(&mut t.discord_show_game, "Include the game's name").changed();
                saved |= ui.checkbox(&mut t.discord_show_button, "Include a link to Alt Manager's download page").changed();
                muted(ui, if t.discord_app_id.trim().is_empty() { "Enter an Application ID to start." } else { &st.discord });
            }

            section(ui, "Discord alerts");
            muted(ui, "Posts to a channel of yours through a webhook link (Discord: channel settings > Integrations). Anyone with the link can post there, so keep it private.");
            ui.horizontal(|ui| {
                let l = ui.label("Webhook link");
                saved |= ui.add(TextEdit::singleline(&mut t.webhook_url).password(true).desired_width(260.0)).labelled_by(l.id).changed();
                let ok = crate::roblox::is_webhook(&t.webhook_url);
                if ui.add_enabled(ok, Button::new("Send a test")).on_disabled_hover_text("Paste a Discord webhook link first").clicked() {
                    self.later(Core::test_webhook);
                }
            });
            if !t.webhook_url.trim().is_empty() {
                for (on, name) in [
                    (&mut t.webhook_on_crash, "When a client closes unexpectedly"),
                    (&mut t.webhook_on_breaker, "When rejoining is paused"),
                    (&mut t.webhook_on_expired, "When a login expires"),
                    (&mut t.webhook_on_launch, "When a launch finishes"),
                ] {
                    saved |= ui.checkbox(on, name).changed();
                }
            }

            section(ui, "Hotkeys");
            muted(ui, "These work while a game is in front. Click one, then press the new keys with Ctrl, Alt or Shift. Delete clears it, Esc cancels.");
            egui::Grid::new("hotkeys").num_columns(2).spacing(vec2(18.0, 5.0)).show(ui, |ui| {
                for (action, name) in input::ACTIONS {
                    let l = ui.label(name);
                    let keys = t.keys(action);
                    let text = if self.picking == Some(action) { "Press keys…" } else if keys.is_empty() { "None" } else { keys };
                    if ui.add(Button::new(text).min_size(vec2(120.0, 0.0))).labelled_by(l.id).clicked() {
                        self.picking = Some(action);
                        self.later(|_| input::reload_hotkeys(true));
                    }
                    ui.end_row();
                }
            });
            if saved {
                st.settings.save();
            }
        });
    }

    /// Every client with a live picture, its load, and its window buttons.
    fn monitor(&mut self, ui: &mut Ui, st: &mut State) {
        let pids: Vec<u32> = st.clients.iter().map(|c| c.pid).collect();
        ui.horizontal(|ui| {
            ui.heading("Monitor");
            let last = st.clients.iter().filter_map(|c| c.usage.back());
            let (cpu, mb) = last.fold((0.0, 0.0), |t, u| (t.0 + u.0, t.1 + u.1));
            ui.label(RichText::new(format!("{} client(s), {cpu:.0}% CPU, {:.1} GB", pids.len(), mb / 1024.0)).color(pal().muted));
        });
        if pids.is_empty() {
            ui.add_space(20.0);
            ui.label(RichText::new("Clients you launch from Method show up here.").color(pal().muted));
            return;
        }
        ui.horizontal(|ui| {
            if ui.button("Arrange").on_hover_text("Tile the game windows").clicked() {
                let n = self.columns;
                self.later(move |c| c.arrange(n));
            }
            if ui.button("Minimize all").clicked() {
                let pids = pids.clone();
                self.later(move |c| c.minimize(&pids));
            }
            if ui.button("Clean memory").on_hover_text("Takes back memory your Roblox clients aren't using right now").clicked() {
                self.later(|c| c.clean_memory(false));
            }
            if st.settings.streamer_mode {
                ui.label(RichText::new("Pictures are off while names are hidden").color(pal().muted));
            } else {
                ui.checkbox(&mut self.live, "Live pictures");
            }
        });
        ui.add_space(6.0);
        ui.ctx().request_repaint_after(Duration::from_secs(2));

        let all = ui.available_width() - 6.0;
        let across = ((all / 260.0) as usize).max(1);
        let wide = (all + 8.0) / across as f32 - 8.0 - 18.0;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Grid::new("monitor").spacing(vec2(8.0, 8.0)).show(ui, |ui| {
                for (i, c) in st.clients.iter().enumerate() {
                    Frame::new().fill(pal().panel).corner_radius(8).inner_margin(9).show(ui, |ui| {
                        ui.set_width(wide);
                        ui.vertical(|ui| self.monitor_card(ui, st, c));
                    });
                    if (i + 1) % across == 0 {
                        ui.end_row();
                    }
                }
            });
        });
    }

    fn monitor_card(&mut self, ui: &mut Ui, st: &State, c: &ops::Client) {
        let (pid, wide) = (c.pid, ui.available_width());
        if self.live && !st.settings.streamer_mode {
            let (r, _) = ui.allocate_exact_size(vec2(wide, wide * 9.0 / 16.0), Sense::hover());
            ui.painter().rect_filled(r, 4.0, pal().bg);
            match self.pictures.get(&pid) {
                Some(t) => {
                    let size = t.resolution_vec2();
                    let fit = size * (r.width() / size.x).min(r.height() / size.y);
                    egui::Image::new((t.id(), fit)).paint_at(ui, egui::Rect::from_center_size(r.center(), fit));
                }
                None => {
                    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "Minimized or still loading", egui::FontId::proportional(11.5), pal().muted);
                }
            }
        }
        let mins = (Utc::now() - c.started).num_minutes();
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(small(if mins >= 60 { format!("{} h {} min", mins / 60, mins % 60) } else { format!("{mins} min") }));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(st.label(c.id)).truncate()));
            });
        });
        let (cpu, mb) = c.usage.back().copied().unwrap_or_default();
        graph(ui, &format!("CPU {cpu:.1}%"), c.usage.iter().map(|u| u.0), 10.0);
        graph(ui, &if mb >= 1024.0 { format!("RAM {:.2} GB", mb / 1024.0) } else { format!("RAM {mb:.0} MB") }, c.usage.iter().map(|u| u.1), 100.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui.small_button("Show").clicked() {
                self.later(move |c| c.show_client(pid));
            }
            if ui.small_button("Minimize").clicked() {
                self.later(move |c| c.minimize(&[pid]));
            }
            let pinned = st.settings.tools.pinned.contains_key(&c.id);
            if ui.small_button(if pinned { "Unpin" } else { "Pin" }).on_hover_text("Keeps the window in this exact place").clicked() {
                self.later(move |c| c.pin(pid));
            }
            if ui.small_button("Close…").clicked() {
                self.dialog = Some(Dialog::Confirm {
                    text: format!("Close {}'s Roblox client?", st.label(c.id)),
                    button: "Close",
                    run: Box::new(move |c| c.lock().close_client(pid)),
                });
            }
        });
    }

    fn settings(&mut self, ui: &mut Ui, st: &mut State) {
        ui.heading("Settings");
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let s = &mut st.settings;
            let mut saved = false;
            section(ui, "Window");
            if ui.checkbox(&mut s.launch_on_windows_startup, "Open Method when I sign in to Windows").changed() {
                if let Err(e) = set_autostart(s.launch_on_windows_startup) {
                    s.launch_on_windows_startup = !s.launch_on_windows_startup;
                    self.dialog = Some(Dialog::Message(format!("Couldn't change the startup setting: {e}")));
                }
                saved = true;
            }
            if ui.checkbox(&mut s.always_on_top, "Keep Method above other windows").changed() {
                ui.ctx().send_viewport_cmd(ViewportCommand::WindowLevel(level(s.always_on_top)));
                saved = true;
            }

            section(ui, "Look");
            ui.horizontal(|ui| {
                let l = ui.label("Theme");
                let before = s.theme.clone();
                ComboBox::from_id_salt("theme").selected_text(&s.theme).show_ui(ui, |ui| {
                    for (name, _) in &theme::THEMES {
                        ui.selectable_value(&mut s.theme, (*name).into(), *name);
                    }
                }).response.labelled_by(l.id);
                let new_theme = s.theme != before;
                let l = ui.label("Accent");
                let mut c = pal().accent;
                let new_accent = ui.color_edit_button_srgba(&mut c).labelled_by(l.id).changed();
                if new_theme || new_accent {
                    // As before, picking a theme also picks its accent.
                    theme::apply(ui.ctx(), &s.theme, &if new_theme { String::new() } else { c.to_hex()[..7].into() }, s.glass_frost);
                    let [r, g, b, _] = pal().accent.to_array();
                    s.accent_color = format!("#{r:02X}{g:02X}{b:02X}");
                    saved = true;
                }
                if pal().glass {
                    let l = ui.label("Frost");
                    let r = ui.add(egui::Slider::new(&mut s.glass_frost, 0..=100)).labelled_by(l.id);
                    if r.on_hover_text("How solid the glass looks").changed() {
                        theme::apply(ui.ctx(), &s.theme, &s.accent_color, s.glass_frost);
                        saved = true;
                    }
                }
            });

            section(ui, "Accounts");
            saved |= ui.checkbox(&mut s.auto_validate_on_startup, "Check every account when Method opens").changed();
            saved |= number(ui, "Check again every", &mut s.auto_validate_interval_minutes, 0..=1440, "minutes (0 = never)");

            section(ui, "Roblox clients");
            saved |= ui.checkbox(&mut s.auto_rejoin, "Rejoin when a client closes unexpectedly").changed();
            let mut flags = ui
                .checkbox(&mut s.optimize_client, "Low-resource mode")
                .on_hover_text("Lowest graphics, capped FPS and low priority, so more clients run at once")
                .changed();
            if s.optimize_client {
                flags |= number(ui, "Cap FPS at", &mut s.optimize_fps_cap, 0..=240, "(0 = no cap)");
            }
            if s.optimize_client && self.no_flags {
                ui.label(RichText::new(NO_FLAGS).color(pal().muted));
            }
            if flags {
                self.later(|c| c.sync_flags());
                saved = true;
            }

            section(ui, "Privacy");
            saved |= ui.checkbox(&mut s.streamer_mode, "Hide names, IDs and pictures").changed();
            saved |= ui.checkbox(&mut s.confirm_before_copy_password, "Ask before copying a password").changed();
            saved |= number(ui, "Clear copied passwords after", &mut s.clipboard_clear_seconds, 0..=600, "seconds (0 = never)");
            saved |= number(ui, "Lock after", &mut s.auto_lock_minutes, 0..=1440, "idle minutes (0 = never)");

            section(ui, "Local API");
            ui.label(RichText::new("Lets scripts and Stream Deck list and launch accounts. Only programs on this PC can reach it, and they need the token.").color(pal().muted));
            let mut api = ui.checkbox(&mut s.local_api_enabled, "Turn on the local API").changed();
            if s.local_api_enabled {
                ui.horizontal(|ui| {
                    let l = ui.label("Port");
                    let r = ui.add(DragValue::new(&mut s.local_api_port).range(1024..=65535)).labelled_by(l.id);
                    api |= r.drag_stopped() || r.lost_focus();
                    if ui.button("Copy token").clicked() {
                        ui.ctx().copy_text(s.local_api_token.clone());
                    }
                    if ui.button("New token").clicked() {
                        s.local_api_token = ops::new_token();
                        api = true;
                    }
                });
                ui.label(small("GET /ping, /accounts, /groups. POST /launch {\"game\", \"accounts\", \"group\"}. Send 'Authorization: Bearer <token>'."));
                if let Some(e) = &st.api_error {
                    ui.colored_label(RED, e);
                }
            }
            if api {
                self.later(Core::apply_server_settings);
                saved = true;
            }
            if saved {
                st.settings.save();
            }

            section(ui, "Vault");
            let how = if st.vault.has_password() { "Locked with your master password." } else { "Locked to your Windows account on this PC." };
            ui.label(RichText::new(how).color(pal().muted));
            ui.horizontal(|ui| {
                if ui.button("Export a backup…").clicked() {
                    self.later(Core::export_vault);
                }
                if ui.button("Import a vault…").clicked() {
                    self.dialog = Some(Dialog::Confirm {
                        text: "Replace every account in Method with the ones in another vault? Your current vault is kept next to it under a dated name. Method restarts afterwards.".into(),
                        button: "Choose a vault",
                        run: Box::new(Core::pick_vault),
                    });
                }
            });

            section(ui, "Updates");
            if ui.checkbox(&mut st.settings.auto_update_enabled, "Look for a new version when Method opens").changed() {
                st.settings.save();
            }
            ui.horizontal(|ui| {
                if ui.button("Check now").clicked() {
                    self.later(|c| c.check_update(true));
                }
                ui.label(small(concat!("You have ", env!("CARGO_PKG_VERSION"))));
            });
        });
    }

    fn usernames(&mut self, ui: &mut Ui, st: &mut State) {
        ui.heading("Usernames");
        ui.label(RichText::new("See which Roblox usernames nobody has. It goes slowly so Roblox doesn't block you.").color(pal().muted));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label("Find free");
            let (find, digits, underscore) = &mut self.find;
            for n in 3..=5 {
                ui.selectable_value(find, Find::Short(n), format!("{n} letters"));
            }
            ui.selectable_value(find, Find::RealWords, "Real words");
            ui.selectable_value(find, Find::MadeUpWords, "Made-up words");
            if matches!(find, Find::Short(_)) {
                ui.checkbox(digits, "Numbers");
                ui.checkbox(underscore, "Underscore");
            }
            if st.names.running {
                if ui.button("Stop").clicked() {
                    st.names.stop();
                }
            } else if primary(ui, true, "Find").clicked() {
                let (find, digits, underscore) = self.find;
                self.later(move |c| match find {
                    Find::Short(len) => c.check_names(ops::short_names(len, digits, underscore)),
                    Find::RealWords => c.check_names(ops::real_words()),
                    Find::MadeUpWords => c.check_names(ops::made_up_words()),
                });
            }
        });
        ui.label(small(match self.find.0 {
            Find::Short(3 | 4) => "Almost all of these are taken. Leave it running while you use Method; it keeps looking.",
            Find::Short(_) => "Every mix of letters, so most can't be said out loud.",
            Find::RealWords => "72,000 English words of 3 to 12 letters. Short ones are nearly all taken.",
            Find::MadeUpWords => "Invented five-letter words you can say, like tevor or qevlo.",
        }));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add(TextEdit::multiline(&mut self.names).hint_text("Or type names to check, one per line").desired_rows(3).desired_width(300.0));
            let names: Vec<String> = self.names.split([',', '\n', ' ']).map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned).collect();
            if ui.add_enabled(!names.is_empty() && !st.names.running, Button::new(format!("Check {}", names.len()))).clicked() {
                st.names.free.retain(|n| !names.iter().any(|m| same(m, n)));
                self.later(move |c| c.check_names(names.into_iter()));
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if st.names.running {
                ui.spinner();
            }
            ui.label(format!("{} free, {} checked", st.names.free.len(), thousands(st.names.checked as i64)));
            if !st.names.free.is_empty() {
                if ui.button("Copy all").clicked() {
                    ui.ctx().copy_text(st.names.free.join("\n"));
                }
                if ui.button("Clear").clicked() {
                    st.names.free.clear();
                }
            }
        });
        ui.colored_label(RED, &st.names.error);
        let all = &st.names.free;
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, 24.0, all.len(), |ui, rows| {
            for name in rows.map(|i| &all[all.len() - 1 - i]) {
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(name.clone());
                    }
                    ui.label(RichText::new(name).font(strong(13.5)));
                });
            }
        });
    }

    // ---------- Dialogs ----------

    /// Draws a dialog and returns it if it should stay open.
    fn show_dialog(&mut self, ctx: &egui::Context, st: &mut State, mut d: Dialog) -> Option<Dialog> {
        let (mut close, mut go) = (false, false);
        let groups = st.groups();
        let modal = Modal::new(egui::Id::unique(("dialog", std::mem::discriminant(&d)))).frame(Frame::popup(&ctx.global_style()).inner_margin(16)).show(ctx, |ui| {
            ui.set_width(if matches!(d, Dialog::Message(_) | Dialog::Confirm { .. } | Dialog::Prompt { .. }) { 380.0 } else { 480.0 });
            let mut buttons = |ui: &mut Ui, ok: bool, text: &str| {
                ui.add_space(10.0);
                right(ui, |ui| {
                    go |= primary(ui, ok, text).clicked();
                    close |= ui.button("Cancel").clicked();
                });
            };
            match &mut d {
                Dialog::Message(text) => {
                    ScrollArea::vertical().max_height(360.0).show(ui, |ui| ui.add(egui::Label::new(text.as_str()).selectable(true).wrap()));
                    ui.add_space(10.0);
                    right(ui, |ui| close = primary(ui, true, "OK").clicked());
                }
                Dialog::Confirm { text, button, .. } => {
                    ui.label(text.as_str());
                    buttons(ui, true, button);
                }
                Dialog::Prompt { title, hint, text, check, .. } => {
                    ui.label(RichText::new(title.as_str()).font(strong(13.5)));
                    let r = ui.add(TextEdit::singleline(text).hint_text(*hint).desired_width(f32::INFINITY));
                    let error = check(text.trim());
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if ui.memory(|m| m.focused().is_none()) {
                        r.request_focus();
                    }
                    ui.label(RichText::new(error.filter(|_| !text.is_empty()).unwrap_or(" ")).small().color(RED));
                    buttons(ui, error.is_none(), "Save");
                    go |= enter && error.is_none();
                }
                Dialog::Import { text, group } => {
                    ui.label(RichText::new("Import cookies").font(strong(13.5)));
                    ui.label(RichText::new("One .ROBLOSECURITY value or Cookie header per line.").color(pal().muted));
                    area(ui, text, 8);
                    group_picker(ui, &groups, group);
                    let n = text.lines().filter_map(normalize_cookie).count();
                    buttons(ui, n > 0, &format!("Import {n}"));
                }
                Dialog::Bulk { text, group, delay } => {
                    ui.label(RichText::new("Log in to several accounts").font(strong(13.5)));
                    ui.label(RichText::new("user:pass, one per line or separated by commas. Usernames and passwords on alternating lines work too. Passwords are saved in the vault so Method can log in again later.").color(pal().muted));
                    area(ui, text, 8);
                    group_picker(ui, &groups, group);
                    ui.horizontal(|ui| {
                        ui.label("Wait");
                        ui.add(DragValue::new(delay).range(0..=600).suffix("s"));
                        ui.label("between logins");
                    });
                    let n = ops::parse_logins(text).len();
                    buttons(ui, n > 0, &format!("Log in to {n}"));
                }
                Dialog::Passwords { logins, group } => {
                    ui.label(RichText::new("Import browser passwords").font(strong(13.5)));
                    ui.label(RichText::new("Method logs in to each account you tick and saves its password in the vault. Solve any puzzle a login window shows. Delete the .csv file afterwards: anyone who opens it can read all your passwords.").color(pal().muted));
                    ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for (on, user, _) in logins.iter_mut() {
                            let known = st.vault.accounts().iter().any(|a| same(&a.username, user));
                            ui.checkbox(on, format!("{}{}", st.mask(user), if known { " (already in Method)" } else { "" }));
                        }
                    });
                    group_picker(ui, &groups, group);
                    let n = logins.iter().filter(|l| l.0).count();
                    buttons(ui, n > 0, &format!("Log in to {n}"));
                }
                Dialog::Create { text, count, month, day, year, gender, group } => {
                    ui.label(RichText::new("Create Roblox accounts").font(strong(13.5)));
                    ui.label(RichText::new("Method fills in the sign-up form for each line. You solve the puzzle.").color(pal().muted));
                    ui.horizontal(|ui| {
                        ui.label("How many");
                        let changed = ui.add(DragValue::new(count).range(1..=50)).changed();
                        if ui.button("New random names").clicked() || changed {
                            *text = new_logins(*count);
                        }
                    });
                    area(ui, text, 6);
                    ui.horizontal(|ui| {
                        ui.label("Birthday");
                        ui.add(DragValue::new(day).range(1..=31).prefix("day "));
                        ui.add(DragValue::new(month).range(1..=12).prefix("month "));
                        let now = Utc::now().year();
                        ui.add(DragValue::new(year).range(now - 90..=now - 13));
                        for g in ["Female", "Male"] {
                            ui.selectable_value(gender, g.into(), g);
                        }
                    });
                    group_picker(ui, &groups, group);
                    let logins = ops::parse_logins(text);
                    let real = chrono::NaiveDate::from_ymd_opt(*year, *month, *day).is_some();
                    let ok = real && !logins.is_empty() && logins.iter().all(|(u, p)| (3..=20).contains(&u.len()) && p.len() >= 8);
                    if !ok {
                        ui.colored_label(RED, "Usernames need 3 to 20 characters, passwords at least 8, and the birthday must be a real date.");
                    }
                    buttons(ui, ok, &format!("Create {}", logins.len()));
                }
                Dialog::Emails { text, error, .. } => {
                    ui.label(RichText::new("Add email addresses").font(strong(13.5)));
                    ui.label(RichText::new("Put an address after each username. Accounts that already have one are skipped, and each needs its password saved.").color(pal().muted));
                    area(ui, text, 8);
                    ui.colored_label(RED, error.as_str());
                    buttons(ui, true, "Add emails");
                }
                Dialog::Payout { ids, payer, group, amount } => {
                    ui.label(RichText::new("Pay Robux from a group").font(strong(13.5)));
                    ComboBox::from_label("Pays").selected_text(st.label(*payer)).show_ui(ui, |ui| {
                        for a in st.vault.accounts() {
                            ui.selectable_value(payer, a.id, st.mask(a.label()));
                        }
                    });
                    let id = group.trim().parse::<i64>().ok().filter(|&g| g > 0);
                    ui.horizontal(|ui| {
                        ui.add(TextEdit::singleline(group).hint_text("Group ID").desired_width(140.0));
                        if ui.add_enabled(id.is_some(), Button::new("Check funds")).clicked() {
                            let (payer, id) = (*payer, id.unwrap_or(0));
                            self.later(move |c| c.check_funds(payer, id));
                        }
                        ui.label(&st.funds);
                    });
                    ui.horizontal(|ui| {
                        ui.add(DragValue::new(amount).range(0..=100_000_000).suffix(" Robux"));
                        let total = amount.saturating_mul(ids.len() as i64);
                        ui.label(format!("each, {} in total to {} account(s)", thousands(total), ids.len()));
                    });
                    buttons(ui, id.is_some() && *amount > 0, "Review payout");
                }
                Dialog::Outfits { id } => {
                    ui.label(RichText::new(format!("Outfits for {}", st.label(*id))).font(strong(13.5)));
                    match &st.outfits {
                        None => { ui.spinner(); }
                        Some(Err(e)) => { ui.colored_label(RED, e); }
                        Some(Ok(all)) if all.is_empty() => { ui.label("No saved outfits."); }
                        Some(Ok(all)) => {
                            ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                                for (outfit, name) in all {
                                    if ui.button(name).clicked() {
                                        let (id, outfit) = (*id, *outfit);
                                        self.later(move |c| c.wear(id, outfit));
                                        close = true;
                                    }
                                }
                            });
                        }
                    }
                    close |= ui.button("Cancel").clicked();
                }
                Dialog::Servers { place } => {
                    ui.label(RichText::new("Public servers").font(strong(13.5)));
                    let mut next = None;
                    match &st.servers {
                        None => { ui.spinner(); }
                        Some(Err(e)) => { ui.colored_label(RED, e); }
                        Some(Ok((all, cursor))) => {
                            if all.is_empty() {
                                ui.label("No public servers found.");
                            }
                            ScrollArea::vertical().max_height(360.0).show_rows(ui, 28.0, all.len(), |ui, rows| {
                                for s in &all[rows] {
                                    ui.horizontal(|ui| {
                                        if ui.button("Use").clicked() {
                                            st.panel.job_id.clone_from(&s.id);
                                            st.panel.server_fields = true;
                                            close = true;
                                        }
                                        ui.label(format!("{} of {} players", s.playing, s.max));
                                        ui.label(small(s.ping.map_or(String::new(), |p| format!("{p} ms"))));
                                    });
                                }
                            });
                            if !cursor.is_empty() && ui.button("Next page").clicked() {
                                next = Some(cursor.clone());
                            }
                        }
                    }
                    if let Some(cursor) = next {
                        let place = *place;
                        self.later(move |c| c.load_servers(place, cursor));
                    }
                    close |= ui.button("Cancel").clicked();
                }
                Dialog::FindGame { text, list } => {
                    ui.horizontal(|ui| {
                        let edit = ui.add_sized([ui.available_width() - 70.0, 24.0], TextEdit::singleline(text).hint_text("Search Roblox games"));
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if ui.button("Search").clicked() || enter {
                            let query = text.trim().to_owned();
                            *list = 0;
                            self.later(move |c| c.find_games(query));
                        }
                    });
                    ui.add_space(6.0);
                    let mut picked = None;
                    match &st.games {
                        None => { ui.spinner(); }
                        Some(Err(e)) => { ui.colored_label(RED, e); }
                        Some(Ok(lists)) => {
                            // A search is one unnamed list.
                            if lists.first().is_some_and(|l| !l.0.is_empty()) {
                                ui.horizontal_wrapped(|ui| {
                                    for (i, (name, _)) in lists.iter().enumerate() {
                                        ui.selectable_value(list, i, name);
                                    }
                                });
                                ui.add_space(4.0);
                            }
                            let games = lists.get(*list).map_or(&[][..], |l| &l.1);
                            if games.is_empty() {
                                ui.label("No games found.");
                            }
                            let height = (ctx.content_rect().height() - 190.0).clamp(120.0, 420.0);
                            ScrollArea::vertical().id_salt(*list).max_height(height).show_rows(ui, 40.0, games.len(), |ui, rows| {
                                let mut wanted = vec![];
                                for g in &games[rows] {
                                    ui.horizontal(|ui| {
                                        let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                                        match self.game_icons.get(&g.place) {
                                            Some(Some(t)) => egui::Image::new((t.id(), r.size())).corner_radius(6).paint_at(ui, r),
                                            icon => {
                                                ui.painter().rect_filled(r, 6, pal().raised);
                                                if icon.is_none() {
                                                    wanted.push(g.place);
                                                }
                                            }
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let n = st.selected.len();
                                            if primary(ui, n > 0 && !st.launching, &format!("Launch {n}")).clicked() {
                                                picked = Some((g.place, true));
                                            }
                                            if ui.button("Use").on_hover_text("Put this game in the launch bar").clicked() {
                                                picked = Some((g.place, false));
                                            }
                                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                                ui.spacing_mut().item_spacing.y = 0.0;
                                                ui.add_space(3.0);
                                                ui.add(egui::Label::new(RichText::new(&g.name).font(strong(13.5))).truncate());
                                                let liked = g.liked.map_or(String::new(), |p| format!(", {p}% liked"));
                                                ui.label(small(match g.last_played {
                                                    Some(t) => format!("Last played {}", ago(Some(t))),
                                                    None => format!("{} playing{liked}", thousands(g.playing)),
                                                }));
                                            });
                                        });
                                    });
                                }
                                if !wanted.is_empty() {
                                    self.game_icons.extend(wanted.iter().map(|&p| (p, None)));
                                    self.later(move |c| c.load_game_icons(wanted));
                                }
                            });
                        }
                    }
                    if let Some((place, launch)) = picked {
                        st.panel.game = place.to_string();
                        // These belong to the game that was there before.
                        st.panel.job_id.clear();
                        st.panel.access_code.clear();
                        st.panel.link_code.clear();
                        if launch {
                            let ids = self.in_view_order(st, true);
                            self.later(move |c| c.launch(ids));
                        }
                        close = true;
                    }
                    ui.add_space(8.0);
                    close |= ui.button("Cancel").clicked();
                }
            }
        });
        close |= modal.should_close();
        if go { self.submit(st, d) } else { (!close).then_some(d) }
    }

    /// Acts on a dialog's main button. Returns the dialog to show next, if any.
    fn submit(&mut self, st: &State, d: Dialog) -> Option<Dialog> {
        match d {
            Dialog::Confirm { run, .. } => self.todo.push(run),
            Dialog::Prompt { text, run, .. } => self.later(move |c| run(c, text.trim().into())),
            Dialog::Import { text, group } => {
                let mut cookies: Vec<String> = text.lines().filter_map(normalize_cookie).collect();
                cookies.sort();
                cookies.dedup();
                self.later(move |c| c.import_cookies(cookies, or_ungrouped(&group)));
            }
            Dialog::Bulk { text, group, delay } => {
                let logins = ops::parse_logins(&text);
                self.later(move |c| c.bulk_login(logins, or_ungrouped(&group), delay));
            }
            Dialog::Passwords { logins, group } => {
                let logins = logins.into_iter().filter(|l| l.0).map(|(_, u, p)| (u, p)).collect();
                self.later(move |c| c.bulk_login(logins, or_ungrouped(&group), 2));
            }
            Dialog::Create { text, month, day, year, gender, group, .. } => {
                let logins = ops::parse_logins(&text);
                self.later(move |c| c.create(logins, (month, day, year), gender, or_ungrouped(&group)));
            }
            Dialog::Emails { ids, text, .. } => {
                let mut emails = vec![];
                for (user, email) in text.lines().filter_map(|l| l.split_once(':')).map(|(u, e)| (u.trim(), e.trim())) {
                    if email.is_empty() {
                        continue;
                    }
                    let id = ids.iter().copied().find(|&id| st.vault.get(id).is_some_and(|a| same(&a.username, user)));
                    let plausible = email.split_once('@').is_some_and(|(n, d)| !n.is_empty() && d.contains('.') && !email.contains(' '));
                    match id.filter(|_| plausible) {
                        Some(id) => emails.push((id, email.to_owned())),
                        None => return Some(Dialog::Emails { error: format!("Check this line: {user}:{email}"), ids, text }),
                    }
                }
                self.later(move |c| c.add_emails(emails));
            }
            Dialog::Payout { ids, payer, group, amount } => {
                let group = group.trim().parse().unwrap_or(0);
                self.later(move |c| c.check_payout(payer, group, ids, amount));
            }
            Dialog::Message(_) | Dialog::Outfits { .. } | Dialog::Servers { .. } | Dialog::FindGame { .. } => {}
        }
        None
    }
}

impl Drop for Main {
    fn drop(&mut self) {
        self.core.lock().settings.last_group = self.group.clone();
    }
}

fn nav_item(ui: &mut Ui, on: bool, name: &str, count: &str) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(Role::Button, true, on, name));
    if on || r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, 5, if on { pal().hover } else { pal().raised });
    }
    let count = ui.painter().text(rect.right_center() - vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, count, egui::FontId::proportional(11.0), pal().muted);
    let clip = rect.with_max_x(count.left() - 6.0);
    let font = if on { strong(12.5) } else { egui::FontId::proportional(12.5) };
    ui.painter().with_clip_rect(clip.intersect(ui.clip_rect())).text(rect.left_center() + vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, name, font, pal().text);
    r
}

fn log_page(ui: &mut Ui, st: &mut State) {
    st.unread = 0;
    ui.heading("Log");
    ui.label(RichText::new("This session. The full history is in activity.log in Method's data folder.").color(pal().muted));
    ui.add_space(6.0);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if st.log.is_empty() {
            ui.label("Nothing has happened yet.");
        }
        for e in &st.log {
            ui.horizontal_top(|ui| {
                ui.label(small(e.time.format("%H:%M:%S").to_string()));
                let color = if e.warn { AMBER } else { pal().text };
                ui.add(egui::Label::new(RichText::new(&e.text).color(color)).wrap());
            });
        }
    });
}

/// A labelled number. True when it changed.
fn number(ui: &mut Ui, before: &str, v: &mut u32, range: std::ops::RangeInclusive<u32>, after: &str) -> bool {
    ui.horizontal(|ui| {
        let l = ui.label(before);
        let r = ui.add(DragValue::new(v).range(range)).labelled_by(l.id);
        ui.label(RichText::new(after).color(pal().muted));
        r.changed()
    })
    .inner
}

const NO_FLAGS: &str = "Another launcher (such as Bloxstrap) manages Roblox on this PC and uses its own FFlags, so graphics and FPS settings from here have no effect. Set them in that launcher.";

/// One row of a two-column grid: a name and a dropdown.
fn choice(ui: &mut Ui, name: &str, value: &mut String, options: &[&str]) -> bool {
    let l = ui.label(name);
    let before = value.clone();
    ComboBox::from_id_salt(name).selected_text(value.as_str()).show_ui(ui, |ui| {
        for o in options {
            ui.selectable_value(value, (*o).into(), *o);
        }
    }).response.labelled_by(l.id);
    ui.end_row();
    *value != before
}

/// A name with a small line of its last two minutes. `least` is the lowest value the top can stand for.
fn graph(ui: &mut Ui, text: &str, values: impl ExactSizeIterator<Item = f32> + Clone, least: f32) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(vec2(88.0, 18.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(88.0);
            ui.label(small(text));
        });
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        let top = values.clone().fold(least, f32::max);
        let from = 60 - values.len();
        let point = |(i, v): (usize, f32)| egui::pos2(r.left() + r.width() * (from + i) as f32 / 59.0, r.bottom() - 1.0 - (r.height() - 2.0) * v / top);
        ui.painter().line(values.enumerate().map(point).collect(), egui::Stroke::new(1.2, pal().accent));
    });
}

fn section(ui: &mut Ui, name: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(name).font(strong(13.5)));
}

fn area(ui: &mut Ui, text: &mut String, rows: usize) {
    ScrollArea::vertical().max_height(rows as f32 * 18.0 + 10.0).show(ui, |ui| {
        ui.add(TextEdit::multiline(text).font(egui::TextStyle::Monospace).desired_rows(rows).desired_width(f32::INFINITY));
    });
}

fn hours(secs: f64) -> String {
    let mins = (secs / 60.0) as u64;
    if mins >= 60 { format!("{}h {}m", mins / 60, mins % 60) } else { format!("{mins}m") }
}

fn new_logins(n: u32) -> String {
    (0..n).map(|_| format!("{}:{}", ops::random_username(), ops::random_password())).collect::<Vec<_>>().join("\n")
}

fn group_name(v: &str) -> Option<&'static str> {
    if v.is_empty() {
        Some("Enter a name.")
    } else if same(v, UNGROUPED) || same(v, "All accounts") {
        Some("That name is reserved.")
    } else {
        None
    }
}

/// Renames a group, or with no new name moves its accounts to Ungrouped.
fn rename_group(st: &mut State, old: &str, new: Option<&str>) {
    st.settings.custom_groups.retain(|g| !same(g, old) && !new.is_some_and(|n| same(g, n)));
    if let Some(n) = new {
        st.settings.custom_groups.push(n.into());
    }
    let to = new.unwrap_or(UNGROUPED);
    st.vault.accounts_mut().iter_mut().filter(|a| same(&a.group, old)).for_each(|a| a.group = to.into());
    st.settings.save();
    st.save();
}

fn edit(st: &mut State, ids: &[Uuid], mut f: impl FnMut(&mut Account)) {
    st.vault.accounts_mut().iter_mut().filter(|a| ids.contains(&a.id)).for_each(&mut f);
    st.save();
}

pub fn level(on_top: bool) -> egui::WindowLevel {
    if on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal }
}

/// After Alt Manager updated itself to Method, its startup entry points at this exe. Replaces that
/// entry with Method's own. False if it belongs to a separate Alt Manager.
pub fn take_over_startup() -> bool {
    use windows::Win32::System::Registry::*;
    use windows::core::w;
    let (run, name) = (w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"), w!("RobloxAltManager"));
    let (mut text, mut bytes) = ([0u16; 1024], 2048);
    // SAFETY: `bytes` is the size of `text`, and RegGetValueW always null-terminates.
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, run, name, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut bytes)) };
    let command = String::from_utf16_lossy(&text).to_lowercase();
    let ours = std::env::current_exe().is_ok_and(|e| command.starts_with(&format!("\"{}\"", e.display()).to_lowercase()));
    if r.is_err() || !ours || set_autostart(true).is_err() {
        return false;
    }
    // SAFETY: constant, null-terminated names.
    let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, run, name) };
    true
}

fn set_autostart(on: bool) -> Result<(), String> {
    use windows::Win32::System::Registry::*;
    use windows::core::{HSTRING, w};
    let run = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let command = HSTRING::from(format!("\"{}\"", exe.display()));
    // SAFETY: the buffer is null-terminated UTF-16 and the byte count includes the terminator.
    let r = unsafe {
        if on {
            let bytes = (command.len() as u32 + 1) * 2;
            RegSetKeyValueW(HKEY_CURRENT_USER, run, w!("Method"), REG_SZ.0, Some(command.as_ptr().cast()), bytes)
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, run, w!("Method")) {
                windows::Win32::Foundation::ERROR_FILE_NOT_FOUND => return Ok(()),
                r => r,
            }
        }
    };
    r.ok().map_err(|e| e.message())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicking_rows() {
        let ids: Vec<Uuid> = (1..=5).map(Uuid::from_u128).collect();
        let (mut sel, mut checked, mut anchor) = (HashSet::new(), HashSet::new(), None);
        let mut click = |checked: &mut HashSet<Uuid>, i: usize, keys| {
            click_row(&mut sel, checked, &ids, &mut anchor, ids[i], keys);
            ids.iter().map(|id| if sel.contains(id) { 'x' } else { '.' }).collect::<String>()
        };
        assert_eq!(click(&mut checked, 0, Modifiers::NONE), "x....");
        assert_eq!(click(&mut checked, 1, Modifiers::NONE), ".x...", "a click moves the highlight");
        assert_eq!(click(&mut checked, 3, Modifiers::SHIFT), ".xxx.");
        assert_eq!(click(&mut checked, 2, Modifiers::CTRL), ".x.x.");
        assert!(checked.is_empty(), "clicking rows never checkmarks them");
        checked.insert(ids[4]);
        assert_eq!(click(&mut checked, 0, Modifiers::NONE), "x...x", "checkmarked rows stay");
        assert_eq!(click(&mut checked, 4, Modifiers::CTRL), "x....");
        assert!(checked.is_empty());
    }

    #[test]
    fn number_grouping() {
        for (n, s) in [(0, "0"), (999, "999"), (1000, "1,000"), (1234567, "1,234,567"), (-1000, "-1,000")] {
            assert_eq!(thousands(n), s);
        }
    }
}

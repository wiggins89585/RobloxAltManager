//! The C# version's themes. `Theme` and `AccentColor` in settings.json mean the same as they did there.
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals, vec2};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

pub const GREEN: Color32 = Color32::from_rgb(0x23, 0xA5, 0x5A);
pub const AMBER: Color32 = Color32::from_rgb(0xF0, 0xB2, 0x32);
pub const RED: Color32 = Color32::from_rgb(0xF2, 0x3F, 0x43);
pub const DARK_RED: Color32 = Color32::from_rgb(0xB4, 0x18, 0x1B);
pub const BLUE: Color32 = Color32::from_rgb(0x5B, 0x9B, 0xD5);
pub const GREY: Color32 = Color32::from_rgb(0x80, 0x84, 0x8E);

/// Name, then background, panel, raised, hover, line, text, muted, accent, selection.
/// The glass themes get their see-through colours from `glass`; these are for where nothing shows through.
#[rustfmt::skip]
pub const THEMES: [(&str, [u32; 9]); 21] = [
    ("Black & White", [0x000000, 0x0E0E0E, 0x1C1C1C, 0x2B2B2B, 0x303030, 0xFFFFFF, 0xA3A3A3, 0xFFFFFF, 0x333333]),
    ("Dark",          [0x1E1F22, 0x2B2D31, 0x383A40, 0x404249, 0x3F4147, 0xDBDEE1, 0x949BA4, 0x5865F2, 0x33386A]),
    ("Light",         [0xF2F3F5, 0xFFFFFF, 0xE3E5E8, 0xD7D9DD, 0xD1D3D7, 0x1E1F22, 0x5C5E66, 0x5865F2, 0xD7DBF7]),
    ("Midnight",      [0x0B0D10, 0x15181D, 0x1E232B, 0x272D37, 0x262B33, 0xE6EAF0, 0x8A93A3, 0x3B82F6, 0x16305E]),
    ("Windows XP",    [0xECE9D8, 0xFFFFFF, 0xD4D0C8, 0xC8E0F4, 0x919B9C, 0x101828, 0x3A4A5A, 0x2F6FD8, 0xCBD9F2]),
    ("Frutiger Aero", [0xDCF2FF, 0xFFFFFF, 0xC7E9F7, 0xB2E2F2, 0x8FCBE2, 0x0B2A3A, 0x3E6A80, 0x17B6C9, 0xBDEAF4]),
    ("Liquid Glass",  [0xEAF0F8, 0xF9FBFD, 0xDFE9F5, 0xD0DFF0, 0xD2DEEC, 0x10203A, 0x4A5A74, 0x2F7BF6, 0xCDE0F9]),
    ("macOS",         [0xECECEC, 0xFDFDFD, 0xE4E4E6, 0xD8D8DB, 0xD0D0D3, 0x1D1D1F, 0x6E6E73, 0x0A84FF, 0xD4E7FE]),
    ("Dracula",       [0x282A36, 0x343746, 0x44475A, 0x4F5267, 0x44475A, 0xF8F8F2, 0x9FA3B3, 0xBD93F9, 0x3B3A5A]),
    ("Nord",          [0x2E3440, 0x3B4252, 0x434C5E, 0x4C566A, 0x434C5E, 0xECEFF4, 0xA9B2C3, 0x88C0D0, 0x3A4961]),
    ("Dark Glass",    [0x101319, 0x1D2128, 0x2A2F39, 0x343A46, 0x4C4E53, 0xF1F4F9, 0xAEB7C6, 0x6EA8FE, 0x213046]),
    ("Roblox Glass",  [0x111213, 0x1F2123, 0x2E3033, 0x393B3D, 0x4D4D4E, 0xFFFFFF, 0xBDBEBE, 0x00A2FF, 0x0A2F43]),
    ("Catppuccin",    [0x1E1E2E, 0x2A2A3C, 0x313244, 0x45475A, 0x45475A, 0xCDD6F4, 0xA6ADC8, 0xCBA6F7, 0x433E5E]),
    ("Tokyo Night",   [0x16161E, 0x1F2335, 0x292E42, 0x343A55, 0x2F344D, 0xC0CAF5, 0x8990B3, 0x7AA2F7, 0x2B3A63]),
    ("One Dark",      [0x21252B, 0x282C34, 0x323842, 0x3E4451, 0x3E4451, 0xDCDFE4, 0x9DA5B4, 0x61AFEF, 0x2F4560]),
    ("Gruvbox",       [0x1D2021, 0x282828, 0x3C3836, 0x504945, 0x504945, 0xEBDBB2, 0xBDAE93, 0xFE8019, 0x5A4228]),
    ("Solarized",     [0x002B36, 0x073642, 0x0E4552, 0x175563, 0x175563, 0xEEE8D5, 0x93A1A1, 0x2AA198, 0x0F5560]),
    ("Forest",        [0x111A15, 0x1A261F, 0x24332A, 0x2F4236, 0x2F4236, 0xE2EDE5, 0x9DB3A4, 0x4CC38A, 0x21483A]),
    ("Sunset",        [0x1F1420, 0x2C1C2C, 0x3A2538, 0x4A2F46, 0x4A2F46, 0xF6E6E4, 0xC2A6AE, 0xFF7A59, 0x5C3040]),
    ("Rose",          [0xFFF4F6, 0xFFFFFF, 0xFBE3E9, 0xF7D3DC, 0xEFC4CF, 0x3A1B26, 0x7D5563, 0xE0457B, 0xFAD4E0]),
    ("Sand",          [0xF5EFE3, 0xFFFBF2, 0xEBE2D0, 0xE0D5BF, 0xD6C9B0, 0x2F281C, 0x6F6450, 0xB7791F, 0xEEDFBF]),
];

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub selection: Color32,
    /// Text on the accent colour.
    pub on_accent: Color32,
    /// Menus and dialogs are never see-through.
    pub popup: Color32,
    pub glass: bool,
}

/// An unknown name gives the first theme, and an unreadable accent the theme's own.
fn palette(name: &str, accent: &str, frost: u32) -> Palette {
    let (_, hex) = THEMES.iter().find(|t| t.0.eq_ignore_ascii_case(name)).unwrap_or(&THEMES[0]);
    let [bg, panel, raised, hover, line, text, muted, own, selection] = hex.map(|c| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8));
    let accent = Color32::from_hex(accent.trim()).map_or(own, |c| c.to_opaque());
    let on_accent = if luma(accent) > 170 { Color32::BLACK } else { Color32::WHITE };
    let p = Palette { bg, panel, raised, hover, line, text, muted, accent, selection, on_accent, popup: panel, glass: false };
    glass(p, name, frost)
}

fn luma(c: Color32) -> u32 {
    (c.r() as u32 * 299 + c.g() as u32 * 587 + c.b() as u32 * 114) / 1000
}

/// See-through surfaces for the glass themes, with the C# version's strengths.
fn glass(p: Palette, name: &str, frost: u32) -> Palette {
    let tint = |rgb: u32, a: u32| Color32::from_rgba_unmultiplied((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, a.min(255) as u8);
    let (panel, selection) = match name.to_ascii_lowercase().as_str() {
        "liquid glass" => (0xFFFFFF, 0xB6D2FB),
        "dark glass" => (0x20242C, 0x3B5C94),
        "roblox glass" => (0x232527, 0x005A8C),
        _ => return p,
    };
    // Even at 0 there is enough left to read text over anything behind the window.
    let top = 0x70 + frost.min(100) * (0xE6 - 0x70) / 100;
    let light = panel == 0xFFFFFF;
    Palette {
        bg: if light { tint(0xEDF4FD, top * 4 / 5) } else { tint(0x101319, top) },
        panel: tint(panel, top * 4 / 5),
        raised: tint(if light { 0xFFFFFF } else { 0x3A414E }, top),
        hover: tint(if light { 0xFFFFFF } else { 0x4A5262 }, top + 0x40),
        line: if light { tint(0x7F93AD, 0x60) } else { tint(0xFFFFFF, 0x40) },
        selection: tint(selection, top + 0x20),
        glass: true,
        ..p
    }
}

thread_local!(static CURRENT: Cell<Palette> = Cell::new(palette("", "", 0)));

/// The colours in use. Only the window's own thread draws.
pub fn pal() -> Palette {
    CURRENT.get()
}

fn is_dark(p: &Palette) -> bool {
    luma(p.popup) < 128
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);

pub fn window() -> HWND {
    HWND(WINDOW.load(Relaxed) as _)
}

/// Remembers the window for `backdrop`, rounds its corners and gives it the exe's icon.
pub fn attach(window: isize) {
    use windows::Win32::{Graphics::Dwm::*, System::LibraryLoader::GetModuleHandleW, UI::{Shell::SetWindowSubclass, WindowsAndMessaging::*}};
    WINDOW.store(window, Relaxed);
    let h = HWND(window as _);
    // SAFETY: `window` is this process's own live window; icon 1 is embedded by build.rs.
    unsafe {
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), 4);
        let _ = SetWindowSubclass(h, Some(spare_taskbar), 0, 0);
        let exe = GetModuleHandleW(None).unwrap_or_default();
        for (kind, size) in [(ICON_SMALL, 16), (ICON_BIG, 32)] {
            if let Ok(icon) = LoadImageW(Some(exe.into()), windows::core::PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR) {
                SendMessageW(h, WM_SETICON, Some(WPARAM(kind as usize)), Some(LPARAM(icon.0 as isize)));
            }
        }
    }
}

/// Maximized, a window without a frame covers the whole screen, and an auto-hiding taskbar can't slide
/// up over that. One free pixel at the bottom lets it.
unsafe extern "system" fn spare_taskbar(h: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    use windows::Win32::UI::{Shell::DefSubclassProc, WindowsAndMessaging::*};
    // SAFETY: Windows calls this with valid arguments; for WM_NCCALCSIZE with w != 0, `l` points to the params.
    unsafe {
        let result = DefSubclassProc(h, msg, w, l);
        if msg == WM_NCCALCSIZE && w.0 != 0 && IsZoomed(h).as_bool() {
            (*(l.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0].bottom -= 1;
        }
        result
    }
}

/// Blurs what is behind the window, for the glass themes.
fn backdrop(on: bool, dark: bool) {
    use windows::Win32::{Graphics::Dwm::*, UI::Controls::MARGINS};
    let h = window();
    if h.is_invalid() {
        return;
    }
    let kind = if on { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_NONE };
    let dark = dark as i32;
    // Reaches up from the bottom edge: from the top, Windows would draw its own buttons under ours.
    let margins = MARGINS { cyBottomHeight: if on { i16::MAX.into() } else { 0 }, ..Default::default() };
    // SAFETY: plain calls on our own window; the values outlive them.
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let _ = DwmExtendFrameIntoClientArea(h, &margins);
        let _ = DwmSetWindowAttribute(h, DWMWA_SYSTEMBACKDROP_TYPE, (&raw const kind).cast(), 4);
    }
}

/// Semibold, for names and headings.
pub fn strong(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("strong".into()))
}

pub fn fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let fallback = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(FontFamily::Name("strong".into()), fallback);
    let dir = std::env::var("WINDIR").unwrap_or("C:\\Windows".into()) + "\\Fonts\\";
    for (file, family) in [("segoeui.ttf", FontFamily::Proportional), ("seguisb.ttf", FontFamily::Name("strong".into()))] {
        // Without Windows' own font, egui's built-in one still works.
        if let Ok(bytes) = std::fs::read(dir.clone() + file) {
            fonts.font_data.insert(file.into(), Arc::new(FontData::from_owned(bytes)));
            fonts.families.get_mut(&family).expect("both families exist").insert(0, file.into());
        }
    }
    ctx.set_fonts(fonts);
}

/// Repaints everything in the named theme.
pub fn apply(ctx: &egui::Context, name: &str, accent: &str, frost: u32) {
    let p = palette(name, accent, frost);
    CURRENT.set(p);
    let dark = is_dark(&p);
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    backdrop(p.glass, dark);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, strong(17.0)),
            (TextStyle::Body, FontId::proportional(12.5)),
            (TextStyle::Button, FontId::proportional(12.5)),
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
        s.spacing.item_spacing = vec2(7.0, 5.0);
        s.spacing.button_padding = vec2(9.0, 3.0);
        s.spacing.interact_size.y = 24.0;
        s.spacing.menu_margin = Margin::same(6);
        s.interaction.selectable_labels = false;
        // The fade paints the background colour, which shows as a band on glass.
        s.spacing.scroll.fade.strength = if p.glass { 0.0 } else { 0.5 };

        s.visuals = if dark { Visuals::dark() } else { Visuals::light() };
        let v = &mut s.visuals;
        v.panel_fill = p.bg;
        v.window_fill = p.popup;
        v.window_stroke = Stroke::new(1.0, p.line);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(6);
        v.extreme_bg_color = p.bg;
        v.table.striped = false;
        v.table.row_stroke = Stroke::new(1.0, p.line);
        v.weak_text_color = Some(p.muted);
        v.hyperlink_color = p.accent;
        v.selection.bg_fill = p.selection;
        v.selection.stroke = Stroke::new(1.0, p.text);
        for (w, fill, edge) in [
            (&mut v.widgets.noninteractive, p.panel, p.line),
            (&mut v.widgets.inactive, p.raised, p.line),
            (&mut v.widgets.hovered, p.hover, p.muted),
            (&mut v.widgets.active, p.hover, p.accent),
            (&mut v.widgets.open, p.hover, p.line),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, edge);
            w.fg_stroke = Stroke::new(1.0, p.text);
            w.corner_radius = CornerRadius::same(4);
            w.expansion = 0.0;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_themes() {
        assert_eq!(palette("nord", "", 0).accent, Color32::from_rgb(0x88, 0xC0, 0xD0));
        assert_eq!(palette("Nord", "#F23F43", 0).accent, RED);
        let base = palette("No such theme", "junk", 0);
        assert_eq!((base.bg, base.accent, base.on_accent), (Color32::BLACK, Color32::WHITE, Color32::BLACK));
        assert_eq!(THEMES.iter().filter(|t| !is_dark(&palette(t.0, "", 0))).count(), 7);
    }

    #[test]
    fn only_glass_is_see_through() {
        for (name, _) in THEMES {
            let p = palette(name, "", 0);
            assert_eq!(p.glass, name.ends_with("Glass"), "{name}");
            assert_eq!(p.bg.is_opaque(), !p.glass, "{name}");
            assert!(p.popup.is_opaque(), "{name}");
        }
        assert!(palette("Liquid Glass", "", 100).bg.a() > palette("Liquid Glass", "", 0).bg.a());
    }
}

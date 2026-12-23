//! Small pictures of game windows for the Monitor page.
use crate::ops::Avatar;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

/// A picture of the window at most `max` pixels wide, even if other windows cover it.
pub fn window(h: HWND, max: i32) -> Option<Avatar> {
    let mut r = RECT::default();
    // SAFETY: a stale handle just fails. A hung window would make PrintWindow wait for it.
    unsafe {
        if IsIconic(h).as_bool() || IsHungAppWindow(h).as_bool() || GetWindowRect(h, &mut r).is_err() {
            return None;
        }
    }
    let (w, t) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || t <= 0 {
        return None;
    }
    let small_w = w.min(max);
    let small_t = (t * small_w / w).max(1);
    let mut rgba = vec![0u8; small_w as usize * small_t as usize * 4];
    // SAFETY: every object made here is released here, and `rgba` has room for the size in `info`.
    let ok = unsafe {
        let screen = GetDC(None);
        let (full, small) = (CreateCompatibleDC(Some(screen)), CreateCompatibleDC(Some(screen)));
        let (full_bmp, small_bmp) = (CreateCompatibleBitmap(screen, w, t), CreateCompatibleBitmap(screen, small_w, small_t));
        let (old_full, old_small) = (SelectObject(full, full_bmp.into()), SelectObject(small, small_bmp.into()));
        // 2 = PW_RENDERFULLCONTENT, without which GPU-drawn windows come out black.
        let drawn = PrintWindow(h, full, PRINT_WINDOW_FLAGS(2)).as_bool();
        SetStretchBltMode(small, HALFTONE);
        let drawn = drawn && StretchBlt(small, 0, 0, small_w, small_t, Some(full), 0, 0, w, t, SRCCOPY).as_bool();
        SelectObject(small, old_small);
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: small_w,
            biHeight: -small_t, // top row first
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let lines = GetDIBits(screen, small_bmp, 0, small_t as u32, Some(rgba.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        SelectObject(full, old_full);
        let _ = DeleteObject(full_bmp.into());
        let _ = DeleteObject(small_bmp.into());
        let _ = DeleteDC(full);
        let _ = DeleteDC(small);
        ReleaseDC(None, screen);
        drawn && lines == small_t
    };
    for p in rgba.chunks_exact_mut(4) {
        p.swap(0, 2);
        p[3] = 255;
    }
    ok.then_some(Avatar { size: [small_w as usize, small_t as usize], rgba })
}

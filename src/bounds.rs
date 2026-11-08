//! Where the timer bar may sit: whole inside the work area (the monitor minus the taskbar) of the
//! monitor it is on, in physical pixels. Monitors left of or above the primary one have negative
//! coordinates, and each can have its own scaling, so everything here works on the OS's own
//! pixels (the process is per-monitor DPI aware) rather than egui points.

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, GetMonitorInfoW, MonitorFromRect, SetWindowRgn, HRGN, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GetClientRect, GetCursorPos, GetSystemMetrics, GetWindowRect, GetWindowTextW, IsZoomed, SetWindowPos,
    HWND_TOPMOST, SM_SWAPBUTTON, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
};

/// A rectangle in physical screen pixels (right/bottom exclusive).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Px {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl Px {
    pub fn new(l: i32, t: i32, w: i32, h: i32) -> Px {
        Px { l, t, r: l + w, b: t + h }
    }
    pub fn w(&self) -> i32 {
        self.r - self.l
    }
    pub fn h(&self) -> i32 {
        self.b - self.t
    }
    pub fn at(&self, l: i32, t: i32) -> Px {
        Px::new(l, t, self.w(), self.h())
    }
}

/// `r` moved (not resized) as little as possible to lie inside `area`; a rectangle larger than the
/// area keeps its top-left corner on the area's.
pub fn clamp(r: Px, area: Px) -> Px {
    let axis = |lo: i32, len: i32, min: i32, max: i32| if len >= max - min { min } else { lo.clamp(min, max - len) };
    r.at(axis(r.l, r.w(), area.l, area.r), axis(r.t, r.h(), area.t, area.b))
}

/// `r` shrunk to `area` where it is larger, then moved inside it as `clamp` does: whole in view.
pub fn fit(r: Px, area: Px) -> Px {
    clamp(Px::new(r.l, r.t, r.w().min(area.w()), r.h().min(area.h())), area)
}

/// Where a resizable window goes to have its whole outer `frame` inside `area` (see `fit`), and
/// the smallest client size that allows it: `min`, lowered on an axis where the area minus the
/// frame's decoration (`frame` less its `client` size: title bar, borders) leaves less room.
pub fn fit_frame(frame: Px, client: (i32, i32), area: Px, min: (i32, i32)) -> (Px, (i32, i32)) {
    let room = (area.w() - (frame.w() - client.0), area.h() - (frame.h() - client.1));
    (fit(frame, area), (min.0.min(room.0), min.1.min(room.1)))
}

/// The folded ball, centre `c` and `radius`, kept whole inside `area`, and the pill-sized window
/// (`size`) around it: centred on the ball where it fits, else pushed inside the area with the
/// ball off-centre. Returns the window and the ball centre's offset within it. Unfolding then
/// grows the pill inside the area while the ball's place on screen stays where it was put.
pub fn fold_layout(c: (i32, i32), radius: i32, size: (i32, i32), area: Px) -> (Px, (i32, i32)) {
    let lo = |min: i32, max: i32| (min + radius, (max - radius).max(min + radius));
    let (x0, x1) = lo(area.l, area.r);
    let (y0, y1) = lo(area.t, area.b);
    let c = (c.0.clamp(x0, x1), c.1.clamp(y0, y1));
    let win = clamp(Px::new(c.0 - size.0 / 2, c.1 - size.1 / 2, size.0, size.1), area);
    (win, (c.0 - win.l, c.1 - win.t))
}

fn px(r: RECT) -> Px {
    Px { l: r.left, t: r.top, r: r.right, b: r.bottom }
}

/// The work area and whole area of the monitor nearest `r` (the primary's when none answers).
pub fn monitor_of(r: Px) -> (Px, Px) {
    let rect = RECT { left: r.l, top: r.t, right: r.r, bottom: r.b };
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: plain queries with a stack out-parameter.
    let ok = unsafe { GetMonitorInfoW(MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST), &mut info) }.as_bool();
    if ok {
        (px(info.rcWork), px(info.rcMonitor))
    } else {
        let full = Px::new(0, 0, 1920, 1080);
        (full, full)
    }
}

pub fn work_area(r: Px) -> Px {
    monitor_of(r).0
}

pub fn window_rect(hwnd: isize) -> Option<Px> {
    let mut r = RECT::default();
    // SAFETY: query on a window handle owned by this process.
    unsafe { GetWindowRect(HWND(hwnd as *mut _), &mut r) }.ok()?;
    Some(px(r))
}

/// Move the window's top-left corner (physical pixels) without resizing or activating it.
pub fn move_window(hwnd: isize, l: i32, t: i32) {
    // SAFETY: as above.
    let _ = unsafe { SetWindowPos(HWND(hwnd as *mut _), None, l, t, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// The window's outer frame, its client size (physical pixels) and its DPI scale (1.0 at 96 DPI,
/// as winit and egui scale it); `None` while it is maximised (Windows owns that frame, a few
/// pixels past the work area).
pub fn frame(hwnd: isize) -> Option<(Px, (i32, i32), f32)> {
    let h = HWND(hwnd as *mut _);
    let mut c = RECT::default();
    // SAFETY: queries on a window handle owned by this process, stack out-parameter.
    unsafe {
        if IsZoomed(h).as_bool() {
            return None;
        }
        GetClientRect(h, &mut c).ok()?;
        Some((window_rect(hwnd)?, (c.right, c.bottom), GetDpiForWindow(h) as f32 / 96.0))
    }
}

/// Put the window's outer frame exactly at `r` without changing its z-order or activating it.
pub fn place(hwnd: isize, r: Px) {
    // SAFETY: as `move_window`.
    let _ = unsafe { SetWindowPos(HWND(hwnd as *mut _), None, r.l, r.t, r.w(), r.h(), SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// This thread's top-level window titled `title` (an egui viewport's window).
pub fn own_window(title: &str) -> Option<isize> {
    struct Find<'a> {
        title: &'a str,
        found: isize,
    }
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        // SAFETY: `lp` is the `Find` below, alive for the synchronous enumeration.
        let find = unsafe { &mut *(lp.0 as *mut Find) };
        let mut buf = [0u16; 64];
        // SAFETY: a live window of this thread, during enumeration.
        let len = unsafe { GetWindowTextW(hwnd, &mut buf) } as usize;
        if find.title.encode_utf16().eq(buf[..len].iter().copied()) {
            find.found = hwnd.0 as isize;
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut find = Find { title, found: 0 };
    // SAFETY: synchronous enumeration of this UI thread's top-level windows only.
    let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(each), LPARAM(&mut find as *mut Find as isize)) };
    (find.found != 0).then_some(find.found)
}

/// Put the window exactly over `r` (physical pixels), above other windows, without activating it.
pub fn cover(hwnd: isize, r: Px) {
    // SAFETY: as `move_window`.
    let _ = unsafe { SetWindowPos(HWND(hwnd as *mut _), Some(HWND_TOPMOST), r.l, r.t, r.w(), r.h(), SWP_NOACTIVATE) };
}

pub fn cursor() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    // SAFETY: plain out-parameter call.
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some((p.x, p.y))
}

/// The primary (usually left) mouse button is held right now, swapped buttons respected.
pub fn primary_held() -> bool {
    // SAFETY: plain state queries.
    unsafe {
        let vk = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_RBUTTON } else { VK_LBUTTON };
        GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000 != 0
    }
}

/// Only this rounded rectangle of the window (window pixels) takes the mouse and is drawn; the rest
/// lets clicks through to whatever is below. `None` restores the whole window.
pub fn set_hit_shape(hwnd: isize, shape: Option<Px>, radius: i32) {
    // SAFETY: the region is handed to the system (SetWindowRgn owns it from then on).
    unsafe {
        let rgn = match shape {
            Some(s) => CreateRoundRectRgn(s.l, s.t, s.r + 1, s.b + 1, radius * 2, radius * 2),
            None => HRGN::default(),
        };
        SetWindowRgn(HWND(hwnd as *mut _), Some(rgn), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Primary 1920×1080 with a 48 px taskbar; a 2560×1440 monitor to its left (negative x) and
    // a little higher.
    const PRIMARY: Px = Px { l: 0, t: 0, r: 1920, b: 1032 };
    const LEFT: Px = Px { l: -2560, t: -200, r: 0, b: 1240 };

    #[test]
    fn the_bar_stays_whole_inside_the_work_area() {
        let bar = Px::new(1700, 1000, 831, 90);
        assert_eq!(clamp(bar, PRIMARY), Px::new(1089, 942, 831, 90));
        // Already inside: untouched (no jitter from re-clamping every frame).
        let inside = Px::new(400, 300, 831, 90);
        assert_eq!(clamp(inside, PRIMARY), inside);
        assert_eq!(clamp(clamp(bar, PRIMARY), PRIMARY), clamp(bar, PRIMARY));
        // Negative coordinates on the left monitor.
        assert_eq!(clamp(Px::new(-2700, -260, 831, 90), LEFT), Px::new(-2560, -200, 831, 90));
        assert_eq!(clamp(Px::new(-300, 1200, 831, 90), LEFT), Px::new(-831, 1150, 831, 90));
        // Larger than the area: pinned to its top-left.
        assert_eq!(clamp(Px::new(50, 50, 3000, 90), PRIMARY).l, 0);
    }

    #[test]
    fn a_window_too_big_for_the_work_area_shrinks_into_it() {
        // Taller than the work area and hanging below the taskbar: shrunk to its height, top on its top.
        assert_eq!(fit(Px::new(100, 80, 1800, 1100), PRIMARY), Px::new(100, 0, 1800, 1032));
        // Wider and taller: exactly the work area.
        assert_eq!(fit(Px::new(-50, -50, 2500, 1500), PRIMARY), PRIMARY);
        // Fits but sticks out: only moved, size kept.
        assert_eq!(fit(Px::new(1500, 700, 800, 500), PRIMARY), Px::new(1120, 532, 800, 500));
        // Already inside: untouched, so nothing is written to the window again.
        let inside = Px::new(200, 100, 1200, 800);
        assert_eq!(fit(inside, PRIMARY), inside);
        // Negative coordinates on the left monitor.
        assert_eq!(fit(Px::new(-2600, 1000, 1800, 1600), LEFT), Px::new(-2560, -200, 1800, 1440));
    }

    #[test]
    fn a_small_high_dpi_work_area_lowers_the_minimum_so_the_frame_fits() {
        // 1280×720 at 150 %: a 672 px tall work area, 45 px of title bar and 11 px of border each
        // side; the usual 560×440 point minimum is 840×660 px, too tall for 672 − 56.
        let area = Px::new(0, 0, 1280, 672);
        let frame = Px::new(-11, 40, 1792, 1136);
        let (to, min) = fit_frame(frame, (1770, 1080), area, (840, 660));
        assert_eq!((to, min), (area, (840, 616)));
        // The client left at that size is exactly the lowered minimum: Windows won't enlarge it.
        assert_eq!(to.h() - (frame.h() - 1080), min.1);
        // A roomy 1080p work area keeps the usual minimum and only shrinks the frame.
        let (to, min) = fit_frame(Px::new(100, 80, 1792, 1136), (1770, 1080), PRIMARY, (840, 660));
        assert_eq!((to, min), (Px::new(100, 0, 1792, 1032), (840, 660)));
    }

    #[test]
    fn the_ball_reaches_the_corner_and_the_pill_unfolds_inside() {
        let pill = (831, 90);
        // Ball dragged past the bottom-right corner: it stops whole at the corner and the window
        // around it is pushed inside, the ball off-centre toward that corner.
        let (win, ball) = fold_layout((1990, 1100), 32, pill, PRIMARY);
        assert_eq!(win, Px::new(1089, 942, 831, 90));
        assert_eq!((win.l + ball.0, win.t + ball.1), (1888, 1000));
        // In the open middle the window is centred on the ball.
        let (win, ball) = fold_layout((900, 500), 32, pill, PRIMARY);
        assert_eq!(ball, (415, 45));
        assert_eq!(win.l + ball.0, 900);
        // Top-left corner of the monitor with negative coordinates.
        let (win, ball) = fold_layout((-3000, -400), 32, pill, LEFT);
        assert_eq!((win.l, win.t), (-2560, -200));
        assert_eq!((win.l + ball.0, win.t + ball.1), (-2528, -168));
    }
}

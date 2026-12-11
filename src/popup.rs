//! Native pop-up host. Menus, pick lists, pop-overs and dialogs open in one
//! warm, hidden, owned window with real Windows acrylic, never in-page CSS
//! blur (owner rule, 2026-11-24). The window loads the same UI in pop-up mode
//! (`index.html?popup=1`), draws only the one surface on a transparent page,
//! and talks to the main page through Rust:
//!
//! main page  -> `popup.open {token, kind, ..., anchor:{x,y,w,h}, placement?}`
//! Rust       -> popup page `window.__smpPopup.render(payload)`
//! popup page -> `popup.size {w,h}`  (Rust places and shows the window)
//! popup page -> `popup.pick {token, id, values?}` or `popup.close {token}`
//! Rust       -> main page event `popup.picked {token,id,values}` / `popup.closed {token}`

use serde_json::Value;
use std::ffi::c_void;
use windows::core::{w, PCSTR};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWINDOWATTRIBUTE, DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient: u32,
    anim: u32,
}

#[repr(C)]
struct WinCompAttrData {
    attr: u32,
    data: *mut c_void,
    size: usize,
}

/// Mocha base tint at 60%, AABBGGRR. Etcher's pop-ups measured frosted at
/// this value with the glass check; 85% read as barely frosted there.
pub const TINT: u32 = 0x992E1E1E;

fn dwm_set<T>(h: HWND, attr: DWMWINDOWATTRIBUTE, v: &T) {
    unsafe {
        let _ = DwmSetWindowAttribute(h, attr, v as *const T as *const c_void, std::mem::size_of::<T>() as u32);
    }
}

fn accent(h: HWND, state: u32, flags: u32, tint: u32) {
    // Looked up once: the glass is set on every pop-up show and resize.
    static SET: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    let Some(addr) = *SET.get_or_init(|| unsafe {
        let lib = LoadLibraryW(w!("user32.dll")).ok()?;
        GetProcAddress(lib, PCSTR(b"SetWindowCompositionAttribute\0".as_ptr())).map(|f| f as usize)
    }) else {
        return;
    };
    unsafe {
        let set: extern "system" fn(HWND, *mut WinCompAttrData) -> i32 = std::mem::transmute(addr);
        let mut policy = AccentPolicy { state, flags, gradient: tint, anim: 0 };
        let mut data = WinCompAttrData {
            attr: 19, // WCA_ACCENT_POLICY
            data: &mut policy as *mut AccentPolicy as *mut c_void,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        set(h, &mut data);
    }
}

/// The house glass sheet (rice skill): no system backdrop, dark mode, round
/// corners, no system border, no DWM open and close animation, accent off and
/// then on so a long-lived window gets its blur back (defect 94). Run on every
/// show, not only at creation.
pub fn glass(hwnd: isize, tint: u32) {
    use windows::Win32::Graphics::Dwm::{DwmEnableBlurBehindWindow, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND};
    use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject};
    let h = HWND(hwnd as *mut c_void);
    dwm_set(h, DWMWA_SYSTEMBACKDROP_TYPE, &1i32);
    dwm_set(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &1i32);
    dwm_set(h, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND.0);
    dwm_set(h, DWMWA_TRANSITIONS_FORCEDISABLED, &1i32);
    dwm_set(h, DWMWA_BORDER_COLOR, &0xFFFF_FFFEu32);
    no_caption(hwnd);
    accent(h, 0, 0, 0);
    unsafe {
        let rgn = CreateRectRgn(0, 0, -1, -1);
        let bb = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: true.into(),
            hRgnBlur: rgn,
            fTransitionOnMaximized: false.into(),
        };
        let _ = DwmEnableBlurBehindWindow(h, &bb);
        let _ = DeleteObject(rgn);
    }
    accent(h, 4, 2, tint);
}

/// The main window's glass: the same sheet with the frame pulled into the
/// page, so the page sits on the blur, and the tint set by the "glass
/// strength" colour setting (0 to 100).
pub fn main_glass(hwnd: isize, strength: u32) {
    use windows::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DWMWA_CAPTION_COLOR};
    use windows::Win32::UI::Controls::MARGINS;
    let h = HWND(hwnd as *mut c_void);
    dwm_set(h, DWMWA_SYSTEMBACKDROP_TYPE, &1i32);
    dwm_set(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &1i32);
    dwm_set(h, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND.0);
    unsafe {
        let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(h, &m);
    }
    // Mocha base as the caption colour (0x00BBGGRR), so no light strip shows.
    dwm_set(h, DWMWA_CAPTION_COLOR, &0x002E_1E1Eu32);
    accent(h, 0, 0, 0);
    unsafe {
        use windows::Win32::Graphics::Dwm::{DwmEnableBlurBehindWindow, DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND};
        use windows::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject};
        let off = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE, fEnable: false.into(), ..Default::default() };
        let _ = DwmEnableBlurBehindWindow(h, &off);
        let rgn = CreateRectRgn(0, 0, -1, -1);
        let on = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: true.into(),
            hRgnBlur: rgn,
            fTransitionOnMaximized: false.into(),
        };
        let _ = DwmEnableBlurBehindWindow(h, &on);
        let _ = DeleteObject(rgn);
    }
    let a = (strength.clamp(20, 100) * 255 / 100) as u32;
    accent(h, 4, 2, (a << 24) | 0x002E_1E1E);
    // Paint the window's own surface clear (black reads as clear under the
    // glass). Windows starts that surface with a light fill and keeps it at
    // the old size after a resize, which showed as a lighter block over
    // part of the page (owner, 2026-12-10). The page covers the whole
    // window, so this paints straight through it rather than being clipped.
    unsafe {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::{FillRect, GetDCEx, GetStockObject, ReleaseDC, BLACK_BRUSH, DCX_CACHE, HBRUSH};
        use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
        let mut rc = RECT::default();
        if GetClientRect(h, &mut rc).is_ok() {
            let dc = GetDCEx(h, None, DCX_CACHE);
            if !dc.is_invalid() {
                FillRect(dc, &rc, HBRUSH(GetStockObject(BLACK_BRUSH).0));
                ReleaseDC(h, dc);
            }
        }
    }
}

/// One fade state per window (generation, level), so each toast window
/// fades on its own.
type FadeState = std::sync::Arc<(std::sync::atomic::AtomicU64, std::sync::atomic::AtomicU32)>;

fn fade_state(hwnd: isize) -> FadeState {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static M: OnceLock<Mutex<HashMap<isize, FadeState>>> = OnceLock::new();
    M.get_or_init(Default::default).lock().unwrap().entry(hwnd).or_default().clone()
}

/// Fades a whole window, glass included, to `to` (0 or 255) over `ms`,
/// turning round from wherever the last fade got to. Used by the toasts, so
/// their glass sheet never shows empty before the words or after them.
pub fn fade(hwnd: isize, to: u8, ms: u32) {
    use std::sync::atomic::Ordering;
    let st = fade_state(hwnd);
    let gen = st.0.fetch_add(1, Ordering::SeqCst) + 1;
    let from = st.1.load(Ordering::SeqCst) as f32;
    let to_f = to as f32;
    let span = ((to_f - from).abs() / 255.0 * ms as f32).max(0.0);
    if span < 1.0 {
        st.1.store(to as u32, Ordering::SeqCst);
        set_alpha(hwnd, Some(to));
        return;
    }
    set_alpha(hwnd, Some(from.round() as u8));
    std::thread::spawn(move || {
        let t0 = std::time::Instant::now();
        loop {
            if st.0.load(Ordering::SeqCst) != gen {
                return;
            }
            let t = (t0.elapsed().as_secs_f32() * 1000.0 / span).min(1.0);
            let k = if to > 0 { 1.0 - (1.0 - t).powi(3) } else { t * t * t };
            let a = from + (to_f - from) * k;
            st.1.store(a.round() as u32, Ordering::SeqCst);
            set_alpha(hwnd, Some(a.round() as u8));
            if t >= 1.0 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    });
}

/// Where the last `fade` of this window got to, 0 to 255.
pub fn fade_level(hwnd: isize) -> u8 {
    fade_state(hwnd).1.load(std::sync::atomic::Ordering::SeqCst) as u8
}

/// Moves a shown window without showing, sizing or activating anything else.
pub fn move_no_activate(hwnd: isize, x: i32, y: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER};
    unsafe {
        let _ = SetWindowPos(HWND(hwnd as *mut c_void), None, x, y, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER);
    }
}

/// Window alpha through the layered style: Some(a) fades, None drops the
/// layered style again so the window draws normally.
pub fn set_alpha(hwnd: isize, a: Option<u8>) {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
    };
    let h = HWND(hwnd as *mut c_void);
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let want = if a.is_some() { ex | WS_EX_LAYERED.0 as isize } else { ex & !(WS_EX_LAYERED.0 as isize) };
        if want != ex {
            SetWindowLongPtrW(h, GWL_EXSTYLE, want);
        }
        if let Some(a) = a {
            let _ = SetLayeredWindowAttributes(h, COLORREF(0), a, LWA_ALPHA);
        }
    }
}

/// The window corner radius the desktop draws, in CSS pixels at 100%: the
/// custom-corner-radius mod's setting while it is on, else Windows' own 8.
pub fn corner_radius() -> u32 {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    let read = |path: PCWSTR, name: PCWSTR| -> Option<u32> {
        let mut v = 0u32;
        let mut n = 4u32;
        let r = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, path, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut u32 as *mut c_void), Some(&mut n))
        };
        r.is_ok().then_some(v)
    };
    match read(w!("SOFTWARE\\Windhawk\\Engine\\Mods\\custom-corner-radius"), w!("Disabled")) {
        Some(0) => read(w!("SOFTWARE\\Windhawk\\Engine\\Mods\\custom-corner-radius\\Settings"), w!("radius"))
            .filter(|r| *r > 0 && *r <= 40)
            .unwrap_or(8),
        _ => 8,
    }
}

/// Windows still paints its old light caption across a frameless window when
/// it gains or loses focus (dialogs take focus). Answer those messages
/// without letting Windows paint anything (Etcher, 2026-11-24).
pub fn no_caption(hwnd: isize) {
    use windows::Win32::UI::Shell::SetWindowSubclass;
    unsafe {
        let _ = SetWindowSubclass(HWND(hwnd as *mut c_void), Some(no_caption_proc), 0xE7C4, 0);
    }
}

unsafe extern "system" fn no_caption_proc(
    hwnd: HWND,
    msg: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::{LPARAM, LRESULT};
    use windows::Win32::UI::Shell::DefSubclassProc;
    match msg {
        0x0086 => DefSubclassProc(hwnd, msg, wp, LPARAM(-1)), // WM_NCACTIVATE: no caption repaint
        0x0085 | 0x00AE | 0x00AF => LRESULT(0),               // WM_NCPAINT, NCUAHDRAWCAPTION, NCUAHDRAWFRAME
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

/// Toasts never take focus from the owner's game or the main window.
pub fn make_no_activate(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    let h = HWND(hwnd as *mut c_void);
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(h, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize);
    }
}

/// Drop the caption and frame bits tao leaves on an undecorated window.
/// With WS_CAPTION still set, the Seamless Borders mod counts the pop-up as a
/// framed window and draws its own ring outside our CSS edge: the double
/// border (owner bug, 2026-12-02). Called after build and before every show,
/// because tao re-applies its style flags on some calls.
pub fn strip_frame(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, GWL_STYLE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_CAPTION, WS_MAXIMIZEBOX,
        WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
    };
    let h = HWND(hwnd as *mut c_void);
    let drop = (WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0 | WS_THICKFRAME.0) as isize;
    unsafe {
        // Styles are a 32-bit value: work in u32 so WS_POPUP's top bit is safe.
        let st = GetWindowLongPtrW(h, GWL_STYLE) as u32;
        let drop = drop as u32;
        // WS_POPUP too, or Seamless Borders draws a second ring round the
        // pop-up (rice defect 73).
        let popup = windows::Win32::UI::WindowsAndMessaging::WS_POPUP.0;
        if st & drop != 0 || st & popup == 0 {
            SetWindowLongPtrW(h, GWL_STYLE, ((st & !drop) | popup) as i32 as isize);
            let _ = SetWindowPos(h, None, 0, 0, 0, 0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
    }
}

/// Show a dialog and give it the keyboard so the name box takes typing.
pub fn show_at_active(hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, SetWindowPos, HWND_TOP, SWP_SHOWWINDOW,
    };
    strip_frame(hwnd);
    let hw = HWND(hwnd as *mut c_void);
    unsafe {
        let _ = SetWindowPos(hw, HWND_TOP, x, y, w, h, SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hw);
    }
}

/// Move, size and show a window without activating it.
pub fn show_at_no_activate(hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    };
    strip_frame(hwnd);
    let hw = HWND(hwnd as *mut c_void);
    unsafe {
        let _ = SetWindowPos(hw, HWND_TOP, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

/// Hide a window without touching focus.
pub fn hide_window(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    unsafe {
        let _ = ShowWindow(HWND(hwnd as *mut c_void), SW_HIDE);
    }
}

/// The work area (screen minus taskbar) of the monitor under a point.
pub fn work_area(x: i32, y: i32) -> (i32, i32, i32, i32) {
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let RECT { left, top, right, bottom } = mi.rcWork;
            return (left, top, right, bottom);
        }
    }
    (0, 0, 1920, 1080)
}

/// Where the pop-up goes, in screen pixels. `anchor` is the element box in
/// screen pixels, `size` the pop-up size. Below the anchor by default, above
/// when there is no room; "right" opens beside it (sub-menus); "center" sits
/// in the middle of the anchor (dialogs over the main window); "point" opens
/// at the anchor's top-left (context menus at the cursor).
pub fn place(anchor: (i32, i32, i32, i32), size: (i32, i32), placement: &str, gap: i32) -> (i32, i32) {
    let (ax, ay, aw, ah) = anchor;
    let (w, h) = size;
    let (l, t, r, b) = work_area(ax + aw / 2, ay + ah / 2);
    let (mut x, mut y) = match placement {
        "center" => (ax + (aw - w) / 2, ay + (ah - h) / 2),
        "point" => (ax, ay),
        "right" => (ax + aw + gap, ay),
        "above" => (ax, ay - h - gap),
        "end" => (ax + aw - w, ay + ah + gap),
        _ => (ax, ay + ah + gap),
    };
    match placement {
        "right" if x + w > r => x = ax - w - gap,
        "point" if y + h > b => y = ay - h,
        "point" | "center" | "right" => {}
        "above" if y < t => y = ay + ah + gap,
        _ if y + h > b => y = ay - h - gap,
        _ => {}
    }
    if placement == "point" && x + w > r {
        x = ax - w;
    }
    x = x.clamp(l, (r - w).max(l));
    y = y.clamp(t, (b - h).max(t));
    (x, y)
}

/// The pending pop-up: what the main page asked for, waiting on the pop-up
/// page to measure itself.
#[derive(Default)]
pub struct Pending {
    pub token: String,
    pub anchor: (i32, i32, i32, i32),
    pub placement: String,
    pub open: bool,
    /// The window is on screen (possibly still at alpha 0).
    pub visible: bool,
    /// Shown at alpha 0 until the page says it painted, or this deadline.
    pub reveal_at: Option<std::time::Instant>,
    /// The page was asked to close: hide the window by this time even if
    /// its close animation never reports back (the ghost menu fix).
    pub hide_by: Option<std::time::Instant>,
}

/// Turn the page's anchor (CSS pixels, relative to the main page) into
/// screen pixels.
pub fn anchor_to_screen(args: &Value, origin: (i32, i32), scale: f64) -> (i32, i32, i32, i32) {
    let a = &args["anchor"];
    let f = |k: &str| a[k].as_f64().unwrap_or(0.0);
    (
        origin.0 + (f("x") * scale).round() as i32,
        origin.1 + (f("y") * scale).round() as i32,
        (f("w") * scale).round() as i32,
        (f("h") * scale).round() as i32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_inside_the_work_area() {
        let (l, t, r, b) = work_area(100, 100);
        let (x, y) = place((r - 10, b - 10, 5, 5), (300, 200), "below", 4);
        assert!(x >= l && x + 300 <= r);
        assert!(y >= t && y + 200 <= b);
    }

    #[test]
    fn flips_above_near_the_bottom() {
        let (_, _, _, b) = work_area(100, 100);
        let (_, y) = place((100, b - 40, 80, 30), (200, 200), "below", 4);
        assert_eq!(y, b - 40 - 200 - 4);
    }
}

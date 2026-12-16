use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            Shell::*,
            WindowsAndMessaging::*,
        },
    },
    core::BOOL,
};

use crate::platform::types::ChromeLayout;

fn rect_contains(r: [i32; 4], x: i32, y: i32) -> bool {
    r[2] > 0
        && r[3] > 0
        && x >= r[0]
        && x < r[0].saturating_add(r[2])
        && y >= r[1]
        && y < r[1].saturating_add(r[3])
}

fn set_dwm_attr<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, val: &T) {
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            attr,
            (val as *const T).cast(),
            std::mem::size_of::<T>() as u32,
        );
    }
}

pub fn configure_borderless_frame(hwnd: HWND, dark_mode: bool) {
    set_dwm_attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
    apply_immersive_dark_mode(hwnd, dark_mode);
}

pub fn apply_immersive_dark_mode(hwnd: HWND, dark_mode: bool) {
    set_dwm_attr(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL::from(dark_mode));
}

pub(crate) fn apply_window_cloak(hwnd: HWND, cloaked: bool) {
    set_dwm_attr(hwnd, DWMWA_CLOAK, &BOOL::from(cloaked));
}

static FIRST_REVEAL_FLUSH_FN: Mutex<fn()> = Mutex::new(real_first_reveal_flush);

pub(crate) fn real_first_reveal_flush() {
    unsafe {
        let _ = DwmFlush();
    }
}

pub(crate) fn noop_first_reveal_flush() {}

pub(crate) fn replace_first_reveal_flush(f: fn()) -> fn() {
    std::mem::replace(&mut *FIRST_REVEAL_FLUSH_FN.lock(), f)
}

pub(crate) fn flush_dwm_for_first_reveal() {
    let f = *FIRST_REVEAL_FLUSH_FN.lock();
    f();
}

pub(crate) fn frame_thickness_y(dpi: u32) -> i32 {
    let dpi = if dpi > 0 { dpi } else { 96 };
    unsafe {
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi)
            .saturating_add(GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi))
    }
}

pub(crate) fn top_border_thickness_y(dpi: u32) -> i32 {
    let dpi = if dpi > 0 { dpi } else { 96 };
    unsafe { GetSystemMetricsForDpi(SM_CYBORDER, dpi).max(1) }
}

pub(crate) fn apply_autohide_taskbar_inset(rect: &mut RECT, edge: Option<u32>) {
    match edge {
        Some(ABE_TOP) => rect.top = rect.top.saturating_add(1),
        Some(ABE_LEFT) => rect.left = rect.left.saturating_add(1),
        Some(ABE_RIGHT) => rect.right = rect.right.saturating_sub(1),
        Some(ABE_BOTTOM) => rect.bottom = rect.bottom.saturating_sub(1),
        _ => {}
    }
}

pub(crate) fn resolve_autohide_edge(
    state: usize,
    has_mon_info: bool,
    work_eq_mon: bool,
    taskbar_pos_ok: bool,
    edge: u32,
) -> Option<u32> {
    if (state & (ABS_AUTOHIDE as usize)) == 0 || !has_mon_info || !work_eq_mon {
        return None;
    }
    if taskbar_pos_ok {
        Some(edge)
    } else {
        Some(ABE_BOTTOM)
    }
}

fn autohide_taskbar_edge(hwnd: HWND) -> Option<u32> {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let has_mon = unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() };
    let pos_ok = unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) } != 0;
    resolve_autohide_edge(state, has_mon, mi.rcWork == mi.rcMonitor, pos_ok, abd.uEdge)
}

pub fn handle_nccalcsize(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if lparam.0 == 0 {
        return LRESULT(0);
    }
    unsafe {
        let zoomed = IsZoomed(hwnd).as_bool();
        let dpi = GetDpiForWindow(hwnd);
        let top_inset = if zoomed {
            frame_thickness_y(dpi)
        } else {
            top_border_thickness_y(dpi)
        };
        if wparam.0 == 0 {
            let rect_ptr = lparam.0 as *mut RECT;
            let orig_top = (*rect_ptr).top;
            let res = DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam);
            let mut r = *rect_ptr;
            r.top = orig_top.saturating_add(top_inset);
            if zoomed {
                apply_autohide_taskbar_inset(&mut r, autohide_taskbar_edge(hwnd));
            }
            *rect_ptr = r;
            res
        } else {
            let params_ptr = lparam.0 as *mut NCCALCSIZE_PARAMS;
            let orig_top = (*params_ptr).rgrc[0].top;
            let res = DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam);
            let mut r = (*params_ptr).rgrc[0];
            r.top = orig_top.saturating_add(top_inset);
            if zoomed {
                apply_autohide_taskbar_inset(&mut r, autohide_taskbar_edge(hwnd));
            }
            (*params_ptr).rgrc[0] = r;
            res
        }
    }
}

pub(crate) fn compute_client_nchittest_code(
    cr: RECT,
    cp: POINT,
    zoomed: bool,
    chrome: &ChromeLayout,
) -> u32 {
    let (w, h) = (
        cr.right.saturating_sub(cr.left),
        cr.bottom.saturating_sub(cr.top),
    );
    let (cx, cy) = (cp.x, cp.y);
    if chrome
        .maximize_button_rect
        .is_some_and(|r| rect_contains(r, cx, cy))
    {
        return HTMAXBUTTON;
    }
    if !zoomed && chrome.resize_border > 0 && w > 0 && h > 0 {
        let top_b = (chrome.resize_border / 2).max(4);
        let corner = chrome.resize_border.max(top_b);
        if (0..w).contains(&cx) && (0..top_b).contains(&cy) {
            if cx < corner {
                return HTTOPLEFT;
            }
            if cx >= w.saturating_sub(corner) {
                return HTTOPRIGHT;
            }
            return HTTOP;
        }
    }
    if (!chrome.drag_rects.is_empty()
        && chrome.drag_rects.iter().any(|&r| rect_contains(r, cx, cy)))
        || (chrome.drag_rects.is_empty()
            && chrome.titlebar_height > 0
            && (0..chrome.titlebar_height).contains(&cy))
    {
        HTCAPTION
    } else {
        HTCLIENT
    }
}

pub fn handle_nchittest(hwnd: HWND, lp: LPARAM, chrome: &ChromeLayout) -> LRESULT {
    let def_hit = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, WPARAM(0), lp) };
    if def_hit.0 as u32 != HTCLIENT {
        return def_hit;
    }
    let mut cr = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut cr) };
    let mut cp = POINT {
        x: (lp.0 & 0xFFFF) as i16 as i32,
        y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    let _ = unsafe { ScreenToClient(hwnd, &mut cp) };
    let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
    LRESULT(compute_client_nchittest_code(cr, cp, zoomed, chrome) as isize)
}

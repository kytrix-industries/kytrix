use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{Controls::MARGINS, Shell::*, WindowsAndMessaging::*},
    },
    core::BOOL,
};

#[derive(Clone, Debug, Default)]
pub struct ChromeLayout {
    pub titlebar_height: i32,
    pub resize_border: i32,
    pub maximize_button_rect: Option<[i32; 4]>,
    pub drag_rects: Vec<[i32; 4]>,
}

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

pub fn extend_frame_into_client(hwnd: HWND, dark_mode: bool) {
    let m = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 1,
        cyBottomHeight: 0,
    };
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &m);
    }
    set_dwm_attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
    apply_immersive_dark_mode(hwnd, dark_mode);
}

pub fn apply_immersive_dark_mode(hwnd: HWND, dark_mode: bool) {
    set_dwm_attr(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &BOOL::from(dark_mode));
}

pub fn handle_nccalcsize(hwnd: HWND, wparam_nonzero: bool, lparam: isize) -> LRESULT {
    if !wparam_nonzero || lparam == 0 {
        return LRESULT(0);
    }
    unsafe {
        let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
        if IsZoomed(hwnd).as_bool() {
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool()
            {
                params.rgrc[0] = mi.rcWork;
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    ..Default::default()
                };
                if (SHAppBarMessage(ABM_GETSTATE, &mut abd) & (ABS_AUTOHIDE as usize)) != 0 {
                    params.rgrc[0].bottom -= 1;
                }
            }
        }
    }
    LRESULT(0)
}

pub fn handle_nchittest(hwnd: HWND, pt: POINT, chrome: &ChromeLayout) -> Option<LRESULT> {
    let mut wr = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wr) }.is_err() {
        return None;
    }
    let (wx, wy) = (pt.x.saturating_sub(wr.left), pt.y.saturating_sub(wr.top));
    let (w, h) = (
        wr.right.saturating_sub(wr.left),
        wr.bottom.saturating_sub(wr.top),
    );
    if !unsafe { IsZoomed(hwnd).as_bool() } && chrome.resize_border > 0 && w > 0 && h > 0 {
        let (b, top_b, c) = (
            chrome.resize_border,
            (chrome.resize_border.saturating_mul(2) / 3).max(5),
            chrome.resize_border.saturating_mul(2).max(12),
        );
        let z = |v: i32, lim: i32| usize::from(v >= c) + usize::from(v >= lim.saturating_sub(c));
        let hit = if (0..b).contains(&wx) {
            Some([HTTOPLEFT, HTLEFT, HTBOTTOMLEFT][z(wy, h)])
        } else if (w.saturating_sub(b)..w).contains(&wx) {
            Some([HTTOPRIGHT, HTRIGHT, HTBOTTOMRIGHT][z(wy, h)])
        } else if (0..top_b).contains(&wy) {
            Some([HTTOPLEFT, HTTOP, HTTOPRIGHT][z(wx, w)])
        } else if (h.saturating_sub(b)..h).contains(&wy) {
            Some([HTBOTTOMLEFT, HTBOTTOM, HTBOTTOMRIGHT][z(wx, w)])
        } else {
            None
        };
        if let Some(code) = hit {
            return Some(LRESULT(code as isize));
        }
    }
    let mut cp = pt;
    let (cx, cy) = if unsafe { ScreenToClient(hwnd, &mut cp).as_bool() } {
        (cp.x, cp.y)
    } else {
        (wx, wy)
    };
    let hit = if chrome
        .maximize_button_rect
        .is_some_and(|r| rect_contains(r, cx, cy))
    {
        HTMAXBUTTON
    } else if (!chrome.drag_rects.is_empty()
        && chrome.drag_rects.iter().any(|&r| rect_contains(r, cx, cy)))
        || (chrome.drag_rects.is_empty()
            && chrome.titlebar_height > 0
            && (0..chrome.titlebar_height).contains(&cy))
    {
        HTCAPTION
    } else {
        HTCLIENT
    };
    Some(LRESULT(hit as isize))
}

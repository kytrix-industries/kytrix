use windows::{
    Win32::{
        Foundation::{HWND, LRESULT, POINT, RECT},
        Graphics::{
            Dwm::{
                DWM_WINDOW_CORNER_PREFERENCE, DWMWA_USE_IMMERSIVE_DARK_MODE,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
                DwmSetWindowAttribute,
            },
            Gdi::{
                GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
                ScreenToClient,
            },
        },
        UI::{
            Controls::MARGINS,
            Shell::{ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage},
            WindowsAndMessaging::{
                GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT,
                HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed, NCCALCSIZE_PARAMS,
            },
        },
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

pub fn extend_frame_into_client(hwnd: HWND, dark_mode: bool) {
    let margins = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 1,
        cyBottomHeight: 0,
    };
    let corner = DWMWCP_ROUND;
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
    apply_immersive_dark_mode(hwnd, dark_mode);
}

pub fn apply_immersive_dark_mode(hwnd: HWND, dark_mode: bool) {
    let enabled = BOOL::from(dark_mode);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&enabled as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

pub fn handle_nccalcsize(hwnd: HWND, wparam_nonzero: bool, lparam: isize) -> LRESULT {
    if !wparam_nonzero || lparam == 0 {
        return LRESULT(0);
    }
    unsafe {
        let params = &mut *(lparam as *mut NCCALCSIZE_PARAMS);
        if IsZoomed(hwnd).as_bool() {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut mi).as_bool() {
                params.rgrc[0] = mi.rcWork;
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    ..Default::default()
                };
                let state = SHAppBarMessage(ABM_GETSTATE, &mut abd);
                if (state & (ABS_AUTOHIDE as usize)) != 0 {
                    params.rgrc[0].bottom -= 1;
                }
            }
        }
    }
    LRESULT(0)
}

pub fn handle_nchittest(hwnd: HWND, screen_pt: POINT, chrome: &ChromeLayout) -> Option<LRESULT> {
    let mut wr = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return None;
        }
    }
    let wx = screen_pt.x - wr.left;
    let wy = screen_pt.y - wr.top;
    let w = wr.right - wr.left;
    let h = wr.bottom - wr.top;
    let zoomed = unsafe { IsZoomed(hwnd).as_bool() };

    if !zoomed && chrome.resize_border > 0 && w > 0 && h > 0 {
        let b = chrome.resize_border;
        let top_b = (b * 2 / 3).max(5);
        let corner = (b * 2).max(12);
        let on_left = wx >= 0 && wx < b;
        let on_right = wx < w && wx >= w - b;
        let on_top = wy >= 0 && wy < top_b;
        let on_bottom = wy < h && wy >= h - b;

        let hit = if on_left {
            if wy < corner {
                Some(HTTOPLEFT)
            } else if wy >= h - corner {
                Some(HTBOTTOMLEFT)
            } else {
                Some(HTLEFT)
            }
        } else if on_right {
            if wy < corner {
                Some(HTTOPRIGHT)
            } else if wy >= h - corner {
                Some(HTBOTTOMRIGHT)
            } else {
                Some(HTRIGHT)
            }
        } else if on_top {
            if wx < corner {
                Some(HTTOPLEFT)
            } else if wx >= w - corner {
                Some(HTTOPRIGHT)
            } else {
                Some(HTTOP)
            }
        } else if on_bottom {
            if wx < corner {
                Some(HTBOTTOMLEFT)
            } else if wx >= w - corner {
                Some(HTBOTTOMRIGHT)
            } else {
                Some(HTBOTTOM)
            }
        } else {
            None
        };
        if let Some(code) = hit {
            return Some(LRESULT(code as isize));
        }
    }

    let mut client_pt = screen_pt;
    let (cx, cy) = if unsafe { ScreenToClient(hwnd, &mut client_pt).as_bool() } {
        (client_pt.x, client_pt.y)
    } else {
        (wx, wy)
    };

    if let Some([mx, my, mw, mh]) = chrome.maximize_button_rect
        && cx >= mx
        && cx < mx + mw
        && cy >= my
        && cy < my + mh
    {
        return Some(LRESULT(HTMAXBUTTON as isize));
    }

    if !chrome.drag_rects.is_empty() {
        for &[dx, dy, dw, dh] in &chrome.drag_rects {
            if cx >= dx && cx < dx + dw && cy >= dy && cy < dy + dh {
                return Some(LRESULT(HTCAPTION as isize));
            }
        }
        return Some(LRESULT(HTCLIENT as isize));
    }

    if chrome.titlebar_height > 0 && cy >= 0 && cy < chrome.titlebar_height {
        return Some(LRESULT(HTCAPTION as isize));
    }

    Some(LRESULT(HTCLIENT as isize))
}

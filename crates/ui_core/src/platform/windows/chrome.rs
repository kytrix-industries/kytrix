use windows::Win32::{
    Foundation::{HWND, LRESULT, POINT, RECT},
    Graphics::{
        Dwm::DwmExtendFrameIntoClientArea,
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    },
    UI::{
        Controls::MARGINS,
        Shell::{ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage},
        WindowsAndMessaging::{
            GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT,
            HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, IsZoomed, NCCALCSIZE_PARAMS,
        },
    },
};

#[derive(Clone, Debug, Default)]
pub struct ChromeLayout {
    pub titlebar_height: i32,
    pub resize_border: i32,
    pub maximize_button_rect: Option<[i32; 4]>,
    pub drag_rects: Vec<[i32; 4]>,
}

pub fn extend_frame_into_client(hwnd: HWND) {
    let margins = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 1,
        cyBottomHeight: 0,
    };
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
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
    let x = screen_pt.x - wr.left;
    let y = screen_pt.y - wr.top;
    let w = wr.right - wr.left;
    let h = wr.bottom - wr.top;
    let zoomed = unsafe { IsZoomed(hwnd).as_bool() };

    if !zoomed && chrome.resize_border > 0 {
        let b = chrome.resize_border;
        let left = x < b;
        let right = x >= w - b;
        let top = y < b;
        let bottom = y >= h - b;
        let code = match (left, right, top, bottom) {
            (true, _, true, _) => Some(HTTOPLEFT),
            (_, true, true, _) => Some(HTTOPRIGHT),
            (true, _, _, true) => Some(HTBOTTOMLEFT),
            (_, true, _, true) => Some(HTBOTTOMRIGHT),
            (true, _, _, _) => Some(HTLEFT),
            (_, true, _, _) => Some(HTRIGHT),
            (_, _, true, _) => Some(HTTOP),
            (_, _, _, true) => Some(HTBOTTOM),
            _ => None,
        };
        if let Some(hit) = code {
            return Some(LRESULT(hit as isize));
        }
    }

    if let Some([mx, my, mw, mh]) = chrome.maximize_button_rect
        && x >= mx
        && x < mx + mw
        && y >= my
        && y < my + mh
    {
        return Some(LRESULT(HTMAXBUTTON as isize));
    }

    if !chrome.drag_rects.is_empty() {
        for &[dx, dy, dw, dh] in &chrome.drag_rects {
            if x >= dx && x < dx + dw && y >= dy && y < dy + dh {
                return Some(LRESULT(HTCAPTION as isize));
            }
        }
        return Some(LRESULT(HTCLIENT as isize));
    }

    if chrome.titlebar_height > 0 && y >= 0 && y < chrome.titlebar_height {
        return Some(LRESULT(HTCAPTION as isize));
    }

    Some(LRESULT(HTCLIENT as isize))
}

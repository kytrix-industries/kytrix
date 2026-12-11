use std::num::NonZeroIsize;

use raw_window_handle::{RawWindowHandle, Win32WindowHandle};
use smol_str::SmolStr;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Registry::*},
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
                SetProcessDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    core::PCWSTR,
};

use crate::{
    error::PlatformError,
    event::{
        Appearance, ImeEvent, InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta,
        ScrollPhase,
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::{
        types::{EditorImeSnapshot, WindowConfig},
        windows::{
            chrome::{
                ChromeLayout, apply_immersive_dark_mode, extend_frame_into_client,
                handle_nccalcsize, handle_nchittest,
            },
            event_loop::Win32EventLoop,
            ime::{cancel_ime, handle_ime_composition, sync_ime_snapshot},
        },
    },
    style::Cursor,
};

pub(crate) fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(crate) fn init_dpi_and_class(
    cls_name: &str,
    style: WNDCLASS_STYLES,
    wnd_proc: WNDPROC,
) -> Result<(HMODULE, Vec<u16>), PlatformError> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let hinst =
        unsafe { GetModuleHandleW(None) }.map_err(|e| PlatformError::Init(e.to_string().into()))?;
    let cls = to_wide(cls_name);
    let wc = WNDCLASSW {
        style,
        lpfnWndProc: wnd_proc,
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    Ok((hinst, cls))
}

#[derive(Default)]
struct Win32WindowState {
    borderless_chrome: bool,
    chrome: ChromeLayout,
    min_size: Option<LogicalSize>,
    max_size: Option<LogicalSize>,
    pending_inputs: Vec<InputKind>,
    size: LogicalSize,
    scale: ScaleFactor,
    cursor: Cursor,
    last_hittest: u32,
    nc_max_pressed: bool,
    mouse_inside: bool,
    mouse_captured: bool,
    pressed_buttons: u8,
    window_focused: bool,
    high_surrogate: Option<u16>,
    last_dark_mode: bool,
    close_requested: bool,
    live_resize_cb: Option<*mut dyn FnMut(LogicalSize, ScaleFactor)>,
    in_live_resize: bool,
}

struct StateResetGuard(*mut Win32WindowState, bool);
impl Drop for StateResetGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if self.1 {
                    (*self.0).live_resize_cb = None;
                } else {
                    (*self.0).in_live_resize = false;
                }
            }
        }
    }
}

pub struct Win32Window {
    hwnd: HWND,
    hinstance: isize,
    state_ptr: *mut Win32WindowState,
    ime_active: bool,
    ime_editor_id: Option<u64>,
}

impl Win32Window {
    pub fn create(config: &WindowConfig) -> Result<Self, PlatformError> {
        Self::create_inner(config, true)
    }
    pub fn create_hidden(config: &WindowConfig) -> Result<Self, PlatformError> {
        Self::create_inner(config, false)
    }

    fn create_inner(cfg: &WindowConfig, show: bool) -> Result<Self, PlatformError> {
        let (hinst, cls) = init_dpi_and_class(
            "KytrixWindowClass",
            CS_HREDRAW | CS_VREDRAW,
            Some(window_proc),
        )?;
        let (title_w, dark) = (to_wide(&cfg.title), is_system_dark_mode());
        let state_ptr = Box::into_raw(Box::new(Win32WindowState {
            borderless_chrome: cfg.borderless_chrome,
            min_size: cfg.min_size,
            max_size: cfg.max_size,
            pending_inputs: Vec::with_capacity(64),
            size: cfg.size,
            last_hittest: HTCLIENT,
            last_dark_mode: dark,
            ..Default::default()
        }));
        let style = if cfg.resizable {
            WS_OVERLAPPEDWINDOW
        } else {
            WS_OVERLAPPEDWINDOW & !(WS_THICKFRAME | WS_MAXIMIZEBOX)
        };
        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(cls.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                cfg.size.width.0.round().max(1.0) as i32,
                cfg.size.height.0.round().max(1.0) as i32,
                None,
                None,
                Some(hinst.into()),
                Some(state_ptr.cast()),
            )
        }
        .map_err(|e| {
            unsafe { drop(Box::from_raw(state_ptr)) };
            PlatformError::WindowCreate(e.to_string().into())
        })?;
        let scale = dpi_scale(hwnd);
        let dpr = scale.value();
        unsafe {
            let st = &mut *state_ptr;
            st.scale = scale;
            st.chrome.resize_border = if cfg.resizable {
                (8.0 * dpr).round() as i32
            } else {
                0
            };
            if cfg.borderless_chrome {
                st.chrome.titlebar_height = (34.0 * dpr).round() as i32;
            }
        }
        if cfg.borderless_chrome {
            extend_frame_into_client(hwnd, dark);
        }
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                (cfg.size.width.0 * dpr).round().max(1.0) as i32,
                (cfg.size.height.0 * dpr).round().max(1.0) as i32,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            (*state_ptr).pending_inputs.clear();
            if show {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
        }
        Ok(Self {
            hwnd,
            hinstance: hinst.0 as isize,
            state_ptr,
            ime_active: true,
            ime_editor_id: None,
        })
    }

    pub fn raw_window_handle(&self) -> Result<RawWindowHandle, PlatformError> {
        let hwnd = NonZeroIsize::new(self.hwnd.0 as isize)
            .ok_or_else(|| PlatformError::WindowCreate("null HWND".into()))?;
        let mut h = Win32WindowHandle::new(hwnd);
        h.hinstance = NonZeroIsize::new(self.hinstance);
        Ok(RawWindowHandle::Win32(h))
    }
    pub fn size(&self) -> LogicalSize {
        let mut rc = RECT::default();
        unsafe {
            if GetClientRect(self.hwnd, &mut rc).is_ok() {
                let dpr = self.scale_factor().value().max(1.0);
                return LogicalSize::new(
                    px((rc.right - rc.left).max(1) as f32 / dpr),
                    px((rc.bottom - rc.top).max(1) as f32 / dpr),
                );
            }
            if !self.state_ptr.is_null() {
                return (*self.state_ptr).size;
            }
        }
        LogicalSize::new(px(1.0), px(1.0))
    }
    pub fn scale_factor(&self) -> ScaleFactor {
        dpi_scale(self.hwnd)
    }
    pub fn refresh_rate_hz(&self) -> f64 {
        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool()
            && dm.dmDisplayFrequency >= 24
        {
            dm.dmDisplayFrequency as f64
        } else {
            60.0
        }
    }
    pub fn set_cursor(&mut self, cursor: Cursor) {
        if !self.state_ptr.is_null()
            && unsafe {
                let st = &mut *self.state_ptr;
                std::mem::replace(&mut st.cursor, cursor) != cursor && st.last_hittest == HTCLIENT
            }
        {
            apply_win32_cursor(cursor);
        }
    }
    pub fn close(&mut self) {
        if !self.state_ptr.is_null() {
            unsafe { (*self.state_ptr).close_requested = true };
        }
    }
    pub fn set_dark_mode(&self, dark: bool) {
        apply_immersive_dark_mode(self.hwnd, dark);
    }
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
    pub fn minimize(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
        }
    }
    pub fn toggle_maximize(&self) {
        toggle_zoom(self.hwnd);
    }
    pub fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.hwnd).as_bool() }
    }
    pub fn close_requested(&self) -> bool {
        unsafe { !self.state_ptr.is_null() && (*self.state_ptr).close_requested }
    }

    pub fn pump_with_live_resize<F: FnMut(LogicalSize, ScaleFactor)>(
        &mut self,
        event_loop: &Win32EventLoop,
        mut on_resize: F,
    ) -> bool {
        let cb: *mut dyn FnMut(LogicalSize, ScaleFactor) = unsafe {
            std::mem::transmute::<
                *mut (dyn FnMut(LogicalSize, ScaleFactor) + '_),
                *mut (dyn FnMut(LogicalSize, ScaleFactor) + 'static),
            >(&mut on_resize as &mut dyn FnMut(LogicalSize, ScaleFactor) as *mut _)
        };
        if !self.state_ptr.is_null() {
            unsafe { (*self.state_ptr).live_resize_cb = Some(cb) };
        }
        let _g = StateResetGuard(self.state_ptr, true);
        event_loop.pump_messages()
    }

    pub fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        let dpr = self.scale_factor().value().max(1.0);
        sync_ime_snapshot(
            self.hwnd,
            &mut self.ime_active,
            &mut self.ime_editor_id,
            snapshot,
            dpr,
        );
    }

    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        if !self.state_ptr.is_null() {
            unsafe { (*self.state_ptr).chrome = chrome };
        }
    }

    pub fn drain_inputs(&mut self) -> Vec<InputKind> {
        let out = if self.state_ptr.is_null() {
            Vec::new()
        } else {
            unsafe { std::mem::take(&mut (*self.state_ptr).pending_inputs) }
        };
        if out
            .iter()
            .any(|ev| matches!(ev, InputKind::WindowFocusChanged { focused: false }))
        {
            cancel_ime(self.hwnd);
        }
        out
    }
}

impl Drop for Win32Window {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.0.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.state_ptr.is_null() {
                drop(Box::from_raw(self.state_ptr));
                self.state_ptr = std::ptr::null_mut();
            }
        }
    }
}

fn is_system_dark_mode() -> bool {
    let (sub, val) = (
        to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        to_wide("AppsUseLightTheme"),
    );
    let (mut data, mut len) = (0u32, 4u32);
    (unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut len),
        )
        .is_err()
    }) || data == 0
}

fn dpi_scale(hwnd: HWND) -> ScaleFactor {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi > 0 {
        ScaleFactor::new(dpi as f32 / 96.0)
    } else {
        ScaleFactor::ONE
    }
}

fn toggle_zoom(hwnd: HWND) {
    unsafe {
        let cmd = if IsZoomed(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_MAXIMIZE
        };
        let _ = ShowWindow(hwnd, cmd);
    }
}

fn apply_win32_cursor(cursor: Cursor) {
    const IDS: [PCWSTR; 12] = [
        IDC_ARROW,
        IDC_HAND,
        IDC_IBEAM,
        IDC_SIZEALL,
        IDC_SIZEALL,
        IDC_SIZEALL,
        IDC_NO,
        IDC_SIZEWE,
        IDC_SIZENS,
        IDC_SIZENWSE,
        IDC_SIZENESW,
        IDC_CROSS,
    ];
    unsafe {
        if let Ok(h) = LoadCursorW(None, IDS[cursor as usize]) {
            SetCursor(Some(h));
        }
    }
}

fn current_modifiers() -> Modifiers {
    [
        (VK_SHIFT, Modifiers::SHIFT),
        (VK_CONTROL, Modifiers::CTRL),
        (VK_MENU, Modifiers::ALT),
        (VK_LWIN, Modifiers::META),
        (VK_RWIN, Modifiers::META),
    ]
    .into_iter()
    .filter(|(k, _)| (unsafe { GetKeyState(k.0 as i32) } as u16 & 0x8000) != 0)
    .fold(Modifiers::empty(), |m, (_, f)| m | f)
}

fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    (
        (lp.0 & 0xFFFF) as i16 as i32,
        ((lp.0 >> 16) & 0xFFFF) as i16 as i32,
    )
}

fn lparam_pt(lp: LPARAM, scale: ScaleFactor) -> LogicalPoint {
    let ((x, y), dpr) = (lparam_xy(lp), scale.value().max(1.0));
    LogicalPoint::new(px(x as f32 / dpr), px(y as f32 / dpr))
}

fn pointer_btn(msg: u32, wp: WPARAM) -> (PointerButton, u8) {
    match msg {
        WM_LBUTTONDOWN | WM_LBUTTONUP => (PointerButton::Primary, 1),
        WM_RBUTTONDOWN | WM_RBUTTONUP => (PointerButton::Secondary, 2),
        WM_MBUTTONDOWN | WM_MBUTTONUP => (PointerButton::Middle, 4),
        _ => match ((wp.0 >> 16) & 0xFFFF) as u16 {
            1 => (PointerButton::Back, 8),
            2 => (PointerButton::Forward, 16),
            xb => (PointerButton::Other(xb), 32),
        },
    }
}

fn map_vk_to_keycode(vk: u16) -> KeyCode {
    use KeyCode::*;
    const LET: [KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIG: [KeyCode; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    const FK: [KeyCode; 12] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
    if (0x41..=0x5A).contains(&vk) {
        return LET[(vk - 0x41) as usize];
    }
    if (0x30..=0x39).contains(&vk) {
        return DIG[(vk - 0x30) as usize];
    }
    if (VK_F1.0..=VK_F1.0 + 11).contains(&vk) {
        return FK[(vk - VK_F1.0) as usize];
    }
    macro_rules! vkm { ($v:expr; $($k:ident => $kc:ident),*) => { match VIRTUAL_KEY($v) { $($k => $kc,)* _ => Unknown($v as u32) } }; }
    vkm!(vk;
        VK_RETURN => Enter, VK_ESCAPE => Escape, VK_BACK => Backspace, VK_TAB => Tab,
        VK_SPACE => Space, VK_DELETE => Delete, VK_INSERT => Insert, VK_HOME => Home,
        VK_END => End, VK_PRIOR => PageUp, VK_NEXT => PageDown, VK_LEFT => ArrowLeft,
        VK_RIGHT => ArrowRight, VK_UP => ArrowUp, VK_DOWN => ArrowDown, VK_LSHIFT => ShiftLeft,
        VK_SHIFT => ShiftLeft, VK_RSHIFT => ShiftRight, VK_LCONTROL => ControlLeft,
        VK_CONTROL => ControlLeft, VK_RCONTROL => ControlRight, VK_LMENU => AltLeft,
        VK_MENU => AltLeft, VK_RMENU => AltRight, VK_LWIN => MetaLeft, VK_RWIN => MetaRight,
        VK_OEM_MINUS => Minus, VK_OEM_PLUS => Equal, VK_OEM_4 => BracketLeft,
        VK_OEM_6 => BracketRight, VK_OEM_5 => Backslash, VK_OEM_1 => Semicolon,
        VK_OEM_7 => Quote, VK_OEM_3 => Backquote, VK_OEM_COMMA => Comma,
        VK_OEM_PERIOD => Period, VK_OEM_2 => Slash
    )
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let def = || unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    if msg == WM_NCCREATE {
        let cs = unsafe { &*(lp.0 as *const CREATESTRUCTW) };
        if !cs.lpCreateParams.is_null() {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        }
        return def();
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Win32WindowState };
    if msg == WM_NCDESTROY {
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        return def();
    }
    if ptr.is_null() {
        return def();
    }
    macro_rules! st {
        ($s:ident => $body:expr) => {
            unsafe {
                let $s = &mut *ptr;
                $body
            }
        };
    }
    let borderless = st!(s => s.borderless_chrome);
    let push = |ev| st!(s => s.pending_inputs.push(ev));
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCCALCSIZE if borderless => return handle_nccalcsize(hwnd, wp.0 != 0, lp.0),
        WM_NCACTIVATE if borderless => return unsafe { DefWindowProcW(hwnd, msg, wp, LPARAM(-1)) },
        WM_NCHITTEST if borderless => {
            let ((x, y), chrome) = (lparam_xy(lp), st!(s => s.chrome.clone()));
            return handle_nchittest(hwnd, POINT { x, y }, &chrome).map_or_else(def, |hit| {
                st!(s => s.last_hittest = hit.0 as u32);
                hit
            });
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONUP if borderless && wp.0 as u32 == HTMAXBUTTON => {
            if msg == WM_NCLBUTTONDOWN {
                st!(s => s.nc_max_pressed = true);
            } else if st!(s => std::mem::take(&mut s.nc_max_pressed)) {
                toggle_zoom(hwnd);
            }
        }
        WM_NCMOUSELEAVE => {
            st!(s => s.nc_max_pressed = false);
            return def();
        }
        WM_CAPTURECHANGED => {
            st!(s => {
                (s.nc_max_pressed, s.pressed_buttons) = (false, 0);
                if std::mem::take(&mut s.mouse_captured) {
                    s.pending_inputs.push(InputKind::PointerCancel);
                }
            });
            return def();
        }
        WM_GETMINMAXINFO => {
            let (dpr, min_sz, max_sz) =
                st!(s => (s.scale.value().max(1.0), s.min_size, s.max_size));
            let mmi = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
            let pt = |s: LogicalSize| POINT {
                x: (s.width.0 * dpr).round() as i32,
                y: (s.height.0 * dpr).round() as i32,
            };
            if let Some(s) = min_sz {
                mmi.ptMinTrackSize = pt(s);
            }
            if let Some(s) = max_sz {
                mmi.ptMaxTrackSize = pt(s);
            }
        }
        WM_SETCURSOR => {
            let ht = (lp.0 & 0xFFFF) as u32;
            let cursor = st!(s => { s.last_hittest = ht; s.cursor });
            return if ht == HTCLIENT {
                apply_win32_cursor(cursor);
                LRESULT(1)
            } else {
                def()
            };
        }
        WM_DPICHANGED => {
            let dpi = (wp.0 & 0xFFFF) as u32;
            if dpi > 0 {
                let scale = ScaleFactor::new(dpi as f32 / 96.0);
                st!(s => { s.scale = scale; s.pending_inputs.push(InputKind::WindowScaleChanged { scale }); });
            }
            unsafe {
                let r = *(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        WM_SIZE => {
            let (w_px, h_px) = ((lp.0 & 0xFFFF) as u32, ((lp.0 >> 16) & 0xFFFF) as u32);
            if wp.0 as u32 == SIZE_MINIMIZED || w_px == 0 || h_px == 0 {
                return LRESULT(0);
            }
            let live = st!(s => {
                let dpr = s.scale.value().max(1.0);
                s.size = LogicalSize::new(px(w_px as f32 / dpr), px(h_px as f32 / dpr));
                s.pending_inputs.push(InputKind::WindowResized { size: s.size, scale: s.scale });
                (!s.in_live_resize).then_some(s.live_resize_cb).flatten().map(|cb| {
                    s.in_live_resize = true;
                    (cb, s.size, s.scale)
                })
            });
            if let Some((cb, size, scale)) = live {
                let _g = StateResetGuard(ptr, false);
                unsafe { (*cb)(size, scale) };
            }
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = msg == WM_SETFOCUS;
            st!(s => { s.window_focused = focused; s.pending_inputs.push(InputKind::WindowFocusChanged { focused }); });
        }
        WM_SETTINGCHANGE => {
            let dark = is_system_dark_mode();
            st!(s => if dark != s.last_dark_mode {
                s.last_dark_mode = dark;
                s.pending_inputs.push(InputKind::AppearanceChanged(if dark { Appearance::Dark } else { Appearance::Light }));
            });
            return def();
        }
        WM_MOUSEMOVE => {
            let modifiers = current_modifiers();
            let entered = st!(s => {
                let position = lparam_pt(lp, s.scale);
                let entered = !std::mem::replace(&mut s.mouse_inside, true);
                if entered {
                    s.pending_inputs.push(InputKind::PointerEnter { position, modifiers });
                }
                s.pending_inputs.push(InputKind::PointerMove { position, modifiers });
                entered
            });
            if entered {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
            }
        }
        WM_MOUSELEAVE => {
            st!(s => { s.mouse_inside = false; s.pending_inputs.push(InputKind::PointerLeave); });
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_LBUTTONUP
        | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
            let down = matches!(
                msg,
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            );
            let ((button, mask), modifiers) = (pointer_btn(msg, wp), current_modifiers());
            let toggle = st!(s => {
                let position = lparam_pt(lp, s.scale);
                if down {
                    s.pressed_buttons |= mask;
                    s.pending_inputs.push(InputKind::PointerDown { position, button, modifiers });
                    !std::mem::replace(&mut s.mouse_captured, true)
                } else {
                    s.pressed_buttons &= !mask;
                    s.pending_inputs.push(InputKind::PointerUp { position, button, modifiers });
                    let rel = s.mouse_captured && s.pressed_buttons == 0;
                    if rel { s.mouse_captured = false; }
                    rel
                }
            });
            if toggle {
                unsafe {
                    if down {
                        SetCapture(hwnd);
                    } else {
                        let _ = ReleaseCapture();
                    }
                }
            }
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let raw = ((wp.0 >> 16) & 0xFFFF) as i16 as f32 / WHEEL_DELTA as f32 * 3.0;
            let (x, y) = lparam_xy(lp);
            let mut pt = POINT { x, y };
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let delta = if msg == WM_MOUSEWHEEL {
                ScrollDelta::Lines { x: 0.0, y: raw }
            } else {
                ScrollDelta::Lines { x: raw, y: 0.0 }
            };
            st!(s => {
                let dpr = s.scale.value().max(1.0);
                s.pending_inputs.push(InputKind::Scroll {
                    position: LogicalPoint::new(px(pt.x as f32 / dpr), px(pt.y as f32 / dpr)),
                    delta,
                    phase: ScrollPhase::Update,
                    modifiers: current_modifiers(),
                });
            });
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let vk = (wp.0 & 0xFFFF) as u16;
            if vk != VK_PROCESSKEY.0 && vk != VK_PACKET.0 {
                let down = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
                push(InputKind::Key {
                    code: map_vk_to_keycode(vk),
                    state: if down { KeyState::Down } else { KeyState::Up },
                    repeat: down && ((lp.0 >> 30) & 1) != 0,
                    text: None,
                    modifiers: current_modifiers(),
                });
            }
        }
        WM_CHAR => {
            let (unit, modifiers) = ((wp.0 & 0xFFFF) as u16, current_modifiers());
            st!(s => {
                let ch = if (0xD800..=0xDBFF).contains(&unit) {
                    s.high_surrogate = Some(unit);
                    None
                } else if (0xDC00..=0xDFFF).contains(&unit) {
                    s.high_surrogate.take().and_then(|hi| char::decode_utf16([hi, unit]).next()?.ok())
                } else {
                    s.high_surrogate = None;
                    char::from_u32(unit as u32)
                };
                if let Some(c) = ch && !c.is_control() && !modifiers.primary_command() && !modifiers.contains(Modifiers::ALT) {
                    let mut buf = [0u8; 4];
                    s.pending_inputs.push(InputKind::Key {
                        code: KeyCode::Unknown(0),
                        state: KeyState::Down,
                        repeat: false,
                        text: Some(SmolStr::new(c.encode_utf8(&mut buf))),
                        modifiers,
                    });
                }
            });
        }
        WM_IME_STARTCOMPOSITION => push(InputKind::Ime(ImeEvent::Enabled)),
        WM_IME_COMPOSITION => {
            let mut evs = Vec::new();
            handle_ime_composition(hwnd, lp, &mut evs);
            st!(s => s.pending_inputs.extend(evs.into_iter().map(InputKind::Ime)));
        }
        WM_IME_ENDCOMPOSITION => push(InputKind::Ime(ImeEvent::Cancel)),
        WM_CLOSE => {
            st!(s => { s.close_requested = true; s.pending_inputs.push(InputKind::CloseRequested); });
        }
        _ => return def(),
    }
    LRESULT(0)
}

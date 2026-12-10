use std::num::NonZeroIsize;

use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use smallvec::SmallVec;
use smol_str::SmolStr;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, InvalidateRect, ScreenToClient,
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        },
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
                SetProcessDpiAwarenessContext,
            },
            Input::{
                Ime::{
                    CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR, GCS_RESULTSTR,
                    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
                    ImmSetCompositionWindow,
                },
                KeyboardAndMouse::{
                    GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
                    TrackMouseEvent, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE,
                    VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10, VK_F11,
                    VK_F12, VK_HOME, VK_INSERT, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN,
                    VK_MENU, VK_NEXT, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6,
                    VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR,
                    VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
                    VK_SPACE, VK_TAB, VK_UP,
                },
            },
            WindowsAndMessaging::{
                CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW,
                DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect, HTCLIENT, HTMAXBUTTON,
                IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW,
                IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IsZoomed, LoadCursorW, MINMAXINFO,
                RegisterClassW, SIZE_MINIMIZED, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW,
                SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetCursor,
                SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, WHEEL_DELTA,
                WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND,
                WM_GETMINMAXINFO, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
                WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN,
                WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
                WM_MOUSEWHEEL, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCCREATE, WM_NCDESTROY,
                WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_RBUTTONDOWN,
                WM_RBUTTONUP, WM_SETCURSOR, WM_SETFOCUS, WM_SETTINGCHANGE, WM_SIZE, WM_SYSKEYDOWN,
                WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW, WS_MAXIMIZEBOX,
                WS_OVERLAPPEDWINDOW, WS_THICKFRAME,
            },
        },
    },
    core::PCWSTR,
};

use crate::{
    error::PlatformError,
    event::{
        Appearance, ImeEvent, ImePreedit, InputKind, KeyCode, KeyState, Modifiers, PointerButton,
        ScrollDelta, ScrollPhase,
    },
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    platform::{
        PlatformWindow, WindowConfig,
        windows::{
            chrome::{
                ChromeLayout, apply_immersive_dark_mode, extend_frame_into_client,
                handle_nccalcsize, handle_nchittest,
            },
            event_loop::Win32EventLoop,
            tsf::TsfBridge,
        },
    },
    style::Cursor,
};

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
    high_surrogate: Option<u16>,
    last_dark_mode: bool,
    close_requested: bool,
    live_resize_cb: Option<*mut dyn FnMut(LogicalSize, ScaleFactor)>,
    in_live_resize: bool,
}

pub struct Win32Window {
    hwnd: HWND,
    hinstance: isize,
    state_ptr: *mut Win32WindowState,
    tsf: TsfBridge,
}

impl Win32Window {
    pub fn create(config: &WindowConfig) -> Result<Self, PlatformError> {
        Self::create_inner(config, true)
    }

    fn create_inner(config: &WindowConfig, show: bool) -> Result<Self, PlatformError> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| PlatformError::Init(e.to_string().into()))?;
        let class_name: Vec<u16> = "KytrixWindowClass\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }

        let title_w: Vec<u16> = config
            .title
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let system_dark = Self::is_system_dark_mode();
        let state = Box::new(Win32WindowState {
            borderless_chrome: config.borderless_chrome,
            chrome: ChromeLayout {
                titlebar_height: if config.borderless_chrome { 34 } else { 0 },
                resize_border: if config.resizable { 8 } else { 0 },
                maximize_button_rect: None,
                drag_rects: Vec::new(),
            },
            min_size: config.min_size,
            max_size: config.max_size,
            pending_inputs: Vec::with_capacity(64),
            size: config.size,
            scale: ScaleFactor::ONE,
            cursor: Cursor::Default,
            last_hittest: HTCLIENT,
            nc_max_pressed: false,
            mouse_inside: false,
            high_surrogate: None,
            last_dark_mode: system_dark,
            close_requested: false,
            live_resize_cb: None,
            in_live_resize: false,
        });
        let state_ptr = Box::into_raw(state);

        let mut style = WS_OVERLAPPEDWINDOW;
        if !config.resizable {
            style &= !(WS_THICKFRAME | WS_MAXIMIZEBOX);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                config.size.width.value().round().max(1.0) as i32,
                config.size.height.value().round().max(1.0) as i32,
                None,
                None,
                Some(hinstance.into()),
                Some(state_ptr.cast()),
            )
        }
        .map_err(|e| {
            unsafe {
                drop(Box::from_raw(state_ptr));
            }
            PlatformError::WindowCreate(e.to_string().into())
        })?;

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let dpi = GetDpiForWindow(hwnd);
            let scale = if dpi > 0 {
                ScaleFactor::new(dpi as f32 / 96.0)
            } else {
                ScaleFactor::ONE
            };
            (*state_ptr).scale = scale;
            if config.borderless_chrome {
                (*state_ptr).chrome.titlebar_height = (34.0 * scale.value()).round() as i32;
                (*state_ptr).chrome.resize_border = if config.resizable {
                    (8.0 * scale.value()).round() as i32
                } else {
                    0
                };
                extend_frame_into_client(hwnd, system_dark);
            }
            let phys_w = (config.size.width.value() * scale.value()).round().max(1.0) as i32;
            let phys_h = (config.size.height.value() * scale.value())
                .round()
                .max(1.0) as i32;
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                phys_w,
                phys_h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            (*state_ptr).pending_inputs.clear();
            if show {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
        }

        Ok(Self {
            hwnd,
            hinstance: hinstance.0 as isize,
            state_ptr,
            tsf: TsfBridge::new(),
        })
    }

    pub fn set_dark_mode(&self, dark: bool) {
        apply_immersive_dark_mode(self.hwnd, dark);
    }

    pub fn pump_with_live_resize<F>(
        &mut self,
        event_loop: &Win32EventLoop,
        mut on_resize: F,
    ) -> bool
    where
        F: FnMut(LogicalSize, ScaleFactor),
    {
        struct LiveResizeGuard(*mut Win32WindowState);
        impl Drop for LiveResizeGuard {
            fn drop(&mut self) {
                unsafe {
                    if !self.0.is_null() {
                        (*self.0).live_resize_cb = None;
                    }
                }
            }
        }
        let cb_ref: &mut dyn FnMut(LogicalSize, ScaleFactor) = &mut on_resize;
        let cb_ptr: *mut dyn FnMut(LogicalSize, ScaleFactor) = unsafe {
            std::mem::transmute::<
                *mut (dyn FnMut(LogicalSize, ScaleFactor) + '_),
                *mut (dyn FnMut(LogicalSize, ScaleFactor) + 'static),
            >(cb_ref as *mut _)
        };
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).live_resize_cb = Some(cb_ptr);
            }
        }
        let _guard = LiveResizeGuard(self.state_ptr);
        event_loop.pump_messages()
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn tsf_mut(&mut self) -> &mut TsfBridge {
        &mut self.tsf
    }

    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).chrome = chrome;
            }
        }
    }

    pub fn minimize(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_MINIMIZE);
        }
    }

    pub fn toggle_maximize(&self) {
        unsafe {
            if IsZoomed(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_MAXIMIZE);
            }
        }
    }

    pub fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.hwnd).as_bool() }
    }

    pub fn is_system_dark_mode() -> bool {
        let subkey: Vec<u16> =
            "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
                .encode_utf16()
                .collect();
        let value_name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
        let mut data: u32 = 0;
        let mut data_len = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(value_name.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut data as *mut u32).cast()),
                Some(&mut data_len),
            )
        };
        if status.is_ok() { data == 0 } else { true }
    }

    pub fn drain_inputs(&mut self) -> Vec<InputKind> {
        let mut out = unsafe {
            if self.state_ptr.is_null() {
                Vec::new()
            } else {
                std::mem::take(&mut (*self.state_ptr).pending_inputs)
            }
        };
        for ime in self.tsf.drain_events() {
            out.push(InputKind::Ime(ime));
        }
        out
    }

    pub fn close_requested(&self) -> bool {
        unsafe { !self.state_ptr.is_null() && (*self.state_ptr).close_requested }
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

impl PlatformWindow for Win32Window {
    fn raw_window_handle(&self) -> Result<RawWindowHandle, PlatformError> {
        let hwnd = NonZeroIsize::new(self.hwnd.0 as isize)
            .ok_or_else(|| PlatformError::WindowCreate("null HWND".into()))?;
        let mut handle = Win32WindowHandle::new(hwnd);
        handle.hinstance = NonZeroIsize::new(self.hinstance);
        Ok(RawWindowHandle::Win32(handle))
    }

    fn raw_display_handle(&self) -> Result<RawDisplayHandle, PlatformError> {
        Ok(RawDisplayHandle::Windows(WindowsDisplayHandle::new()))
    }

    fn size(&self) -> LogicalSize {
        let mut rc = RECT::default();
        unsafe {
            if GetClientRect(self.hwnd, &mut rc).is_ok() {
                let dpr = self.scale_factor().value().max(1.0);
                return LogicalSize::new(
                    px((rc.right - rc.left).max(1) as f32 / dpr),
                    px((rc.bottom - rc.top).max(1) as f32 / dpr),
                );
            }
        }
        unsafe { (*self.state_ptr).size }
    }

    fn scale_factor(&self) -> ScaleFactor {
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi > 0 {
            ScaleFactor::new(dpi as f32 / 96.0)
        } else {
            ScaleFactor::ONE
        }
    }

    fn refresh_rate_hz(&self) -> f64 {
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

    fn set_title(&mut self, title: &str) {
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        let should_apply = unsafe {
            if self.state_ptr.is_null() {
                false
            } else {
                let prev = (*self.state_ptr).cursor;
                (*self.state_ptr).cursor = cursor;
                prev != cursor && (*self.state_ptr).last_hittest == HTCLIENT
            }
        };
        if should_apply {
            apply_win32_cursor(cursor);
        }
    }

    fn set_ime_spot(&mut self, rect: LogicalRect) {
        self.tsf.set_caret_rect(rect);
        let dpr = self.scale_factor().value().max(1.0);
        let x = (rect.origin.x.value() * dpr).round() as i32;
        let y = ((rect.origin.y.value() + rect.size.height.value()) * dpr).round() as i32;
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if !himc.0.is_null() {
                let comp = COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: POINT { x, y },
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCompositionWindow(himc, &comp);
                let _ = ImmReleaseContext(self.hwnd, himc);
            }
        }
    }

    fn request_redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn close(&mut self) {
        unsafe {
            if !self.state_ptr.is_null() {
                (*self.state_ptr).close_requested = true;
            }
        }
    }
}

fn apply_win32_cursor(cursor: Cursor) {
    let id = match cursor {
        Cursor::Default => IDC_ARROW,
        Cursor::Pointer => IDC_HAND,
        Cursor::Text => IDC_IBEAM,
        Cursor::Move | Cursor::Grab | Cursor::Grabbing => IDC_SIZEALL,
        Cursor::NotAllowed => IDC_NO,
        Cursor::ResizeEw => IDC_SIZEWE,
        Cursor::ResizeNs => IDC_SIZENS,
        Cursor::ResizeNwse => IDC_SIZENWSE,
        Cursor::ResizeNesw => IDC_SIZENESW,
        Cursor::Crosshair => IDC_CROSS,
    };
    unsafe {
        if let Ok(hcur) = LoadCursorW(None, id) {
            SetCursor(Some(hcur));
        }
    }
}

fn current_modifiers() -> Modifiers {
    let mut mods = Modifiers::empty();
    unsafe {
        if (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 {
            mods |= Modifiers::SHIFT;
        }
        if (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 {
            mods |= Modifiers::CTRL;
        }
        if (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 {
            mods |= Modifiers::ALT;
        }
        if ((GetKeyState(VK_LWIN.0 as i32) | GetKeyState(VK_RWIN.0 as i32)) as u16 & 0x8000) != 0 {
            mods |= Modifiers::META;
        }
    }
    mods
}

fn lparam_client_point(lparam: LPARAM, scale: ScaleFactor) -> LogicalPoint {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    let dpr = scale.value().max(1.0);
    LogicalPoint::new(px(x / dpr), px(y / dpr))
}

fn map_vk_to_keycode(vk: u16) -> KeyCode {
    match vk {
        0x41 => KeyCode::KeyA,
        0x42 => KeyCode::KeyB,
        0x43 => KeyCode::KeyC,
        0x44 => KeyCode::KeyD,
        0x45 => KeyCode::KeyE,
        0x46 => KeyCode::KeyF,
        0x47 => KeyCode::KeyG,
        0x48 => KeyCode::KeyH,
        0x49 => KeyCode::KeyI,
        0x4A => KeyCode::KeyJ,
        0x4B => KeyCode::KeyK,
        0x4C => KeyCode::KeyL,
        0x4D => KeyCode::KeyM,
        0x4E => KeyCode::KeyN,
        0x4F => KeyCode::KeyO,
        0x50 => KeyCode::KeyP,
        0x51 => KeyCode::KeyQ,
        0x52 => KeyCode::KeyR,
        0x53 => KeyCode::KeyS,
        0x54 => KeyCode::KeyT,
        0x55 => KeyCode::KeyU,
        0x56 => KeyCode::KeyV,
        0x57 => KeyCode::KeyW,
        0x58 => KeyCode::KeyX,
        0x59 => KeyCode::KeyY,
        0x5A => KeyCode::KeyZ,
        0x30 => KeyCode::Digit0,
        0x31 => KeyCode::Digit1,
        0x32 => KeyCode::Digit2,
        0x33 => KeyCode::Digit3,
        0x34 => KeyCode::Digit4,
        0x35 => KeyCode::Digit5,
        0x36 => KeyCode::Digit6,
        0x37 => KeyCode::Digit7,
        0x38 => KeyCode::Digit8,
        0x39 => KeyCode::Digit9,
        v if v == VK_RETURN.0 => KeyCode::Enter,
        v if v == VK_ESCAPE.0 => KeyCode::Escape,
        v if v == VK_BACK.0 => KeyCode::Backspace,
        v if v == VK_TAB.0 => KeyCode::Tab,
        v if v == VK_SPACE.0 => KeyCode::Space,
        v if v == VK_DELETE.0 => KeyCode::Delete,
        v if v == VK_INSERT.0 => KeyCode::Insert,
        v if v == VK_HOME.0 => KeyCode::Home,
        v if v == VK_END.0 => KeyCode::End,
        v if v == VK_PRIOR.0 => KeyCode::PageUp,
        v if v == VK_NEXT.0 => KeyCode::PageDown,
        v if v == VK_LEFT.0 => KeyCode::ArrowLeft,
        v if v == VK_RIGHT.0 => KeyCode::ArrowRight,
        v if v == VK_UP.0 => KeyCode::ArrowUp,
        v if v == VK_DOWN.0 => KeyCode::ArrowDown,
        v if v == VK_LSHIFT.0 || v == VK_SHIFT.0 => KeyCode::ShiftLeft,
        v if v == VK_RSHIFT.0 => KeyCode::ShiftRight,
        v if v == VK_LCONTROL.0 || v == VK_CONTROL.0 => KeyCode::ControlLeft,
        v if v == VK_RCONTROL.0 => KeyCode::ControlRight,
        v if v == VK_LMENU.0 || v == VK_MENU.0 => KeyCode::AltLeft,
        v if v == VK_RMENU.0 => KeyCode::AltRight,
        v if v == VK_LWIN.0 => KeyCode::MetaLeft,
        v if v == VK_RWIN.0 => KeyCode::MetaRight,
        v if v == VK_F1.0 => KeyCode::F1,
        v if v == VK_F2.0 => KeyCode::F2,
        v if v == VK_F3.0 => KeyCode::F3,
        v if v == VK_F4.0 => KeyCode::F4,
        v if v == VK_F5.0 => KeyCode::F5,
        v if v == VK_F6.0 => KeyCode::F6,
        v if v == VK_F7.0 => KeyCode::F7,
        v if v == VK_F8.0 => KeyCode::F8,
        v if v == VK_F9.0 => KeyCode::F9,
        v if v == VK_F10.0 => KeyCode::F10,
        v if v == VK_F11.0 => KeyCode::F11,
        v if v == VK_F12.0 => KeyCode::F12,
        v if v == VK_OEM_MINUS.0 => KeyCode::Minus,
        v if v == VK_OEM_PLUS.0 => KeyCode::Equal,
        v if v == VK_OEM_4.0 => KeyCode::BracketLeft,
        v if v == VK_OEM_6.0 => KeyCode::BracketRight,
        v if v == VK_OEM_5.0 => KeyCode::Backslash,
        v if v == VK_OEM_1.0 => KeyCode::Semicolon,
        v if v == VK_OEM_7.0 => KeyCode::Quote,
        v if v == VK_OEM_3.0 => KeyCode::Backquote,
        v if v == VK_OEM_COMMA.0 => KeyCode::Comma,
        v if v == VK_OEM_PERIOD.0 => KeyCode::Period,
        v if v == VK_OEM_2.0 => KeyCode::Slash,
        other => KeyCode::Unknown(other as u32),
    }
}

fn read_ime_string(
    hwnd: HWND,
    flag: windows::Win32::UI::Input::Ime::IME_COMPOSITION_STRING,
) -> Option<SmolStr> {
    unsafe {
        let himc = ImmGetContext(hwnd);
        if himc.0.is_null() {
            return None;
        }
        let byte_len = ImmGetCompositionStringW(himc, flag, None, 0);
        if byte_len <= 0 {
            let _ = ImmReleaseContext(hwnd, himc);
            return None;
        }
        let mut buf = vec![0u16; (byte_len as usize) / 2];
        let written =
            ImmGetCompositionStringW(himc, flag, Some(buf.as_mut_ptr().cast()), byte_len as u32);
        let _ = ImmReleaseContext(hwnd, himc);
        if written <= 0 {
            return None;
        }
        buf.truncate((written as usize) / 2);
        Some(SmolStr::from(String::from_utf16_lossy(&buf)))
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        if !cs.lpCreateParams.is_null() {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let ptr = unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA)
            as *mut Win32WindowState
    };
    if msg == WM_NCDESTROY {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let state = unsafe { &mut *ptr };
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCCALCSIZE if state.borderless_chrome => {
            handle_nccalcsize(hwnd, wparam.0 != 0, lparam.0)
        }
        WM_NCACTIVATE if state.borderless_chrome => unsafe {
            DefWindowProcW(hwnd, msg, wparam, LPARAM(-1))
        },
        WM_NCHITTEST if state.borderless_chrome => {
            let pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            if let Some(hit) = handle_nchittest(hwnd, pt, &state.chrome) {
                state.last_hittest = hit.0 as u32;
                return hit;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_NCLBUTTONDOWN if state.borderless_chrome && wparam.0 as u32 == HTMAXBUTTON => {
            state.nc_max_pressed = true;
            LRESULT(0)
        }
        WM_NCLBUTTONUP if state.borderless_chrome && wparam.0 as u32 == HTMAXBUTTON => {
            if std::mem::take(&mut state.nc_max_pressed) {
                unsafe {
                    if IsZoomed(hwnd).as_bool() {
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                    } else {
                        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                }
            }
            LRESULT(0)
        }
        WM_NCMOUSELEAVE | WM_CAPTURECHANGED => {
            state.nc_max_pressed = false;
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_GETMINMAXINFO => {
            let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            let dpr = state.scale.value().max(1.0);
            if let Some(min_sz) = state.min_size {
                mmi.ptMinTrackSize.x = (min_sz.width.value() * dpr).round() as i32;
                mmi.ptMinTrackSize.y = (min_sz.height.value() * dpr).round() as i32;
            }
            if let Some(max_sz) = state.max_size {
                mmi.ptMaxTrackSize.x = (max_sz.width.value() * dpr).round() as i32;
                mmi.ptMaxTrackSize.y = (max_sz.height.value() * dpr).round() as i32;
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let ht = (lparam.0 & 0xFFFF) as u32;
            state.last_hittest = ht;
            if ht == HTCLIENT {
                apply_win32_cursor(state.cursor);
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DPICHANGED => {
            let dpi_x = (wparam.0 & 0xFFFF) as u32;
            if dpi_x > 0 {
                state.scale = ScaleFactor::new(dpi_x as f32 / 96.0);
                state
                    .pending_inputs
                    .push(InputKind::WindowScaleChanged { scale: state.scale });
            }
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            LRESULT(0)
        }
        WM_SIZE => {
            let w_px = (lparam.0 & 0xFFFF) as u32;
            let h_px = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if wparam.0 as u32 == SIZE_MINIMIZED || w_px == 0 || h_px == 0 {
                return LRESULT(0);
            }
            let dpr = state.scale.value().max(1.0);
            state.size = LogicalSize::new(px(w_px as f32 / dpr), px(h_px as f32 / dpr));
            state.pending_inputs.push(InputKind::WindowResized {
                size: state.size,
                scale: state.scale,
            });
            if !state.in_live_resize
                && let Some(cb) = state.live_resize_cb
            {
                let size = state.size;
                let scale = state.scale;
                state.in_live_resize = true;
                unsafe {
                    (*cb)(size, scale);
                }
                state.in_live_resize = false;
            }
            LRESULT(0)
        }
        WM_SETFOCUS => {
            state
                .pending_inputs
                .push(InputKind::WindowFocusChanged { focused: true });
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            state
                .pending_inputs
                .push(InputKind::WindowFocusChanged { focused: false });
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            let dark = Win32Window::is_system_dark_mode();
            if dark != state.last_dark_mode {
                state.last_dark_mode = dark;
                state
                    .pending_inputs
                    .push(InputKind::AppearanceChanged(if dark {
                        Appearance::Dark
                    } else {
                        Appearance::Light
                    }));
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            let pos = lparam_client_point(lparam, state.scale);
            let modifiers = current_modifiers();
            if !state.mouse_inside {
                state.mouse_inside = true;
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
                state.pending_inputs.push(InputKind::PointerEnter {
                    position: pos,
                    modifiers,
                });
            }
            state.pending_inputs.push(InputKind::PointerMove {
                position: pos,
                modifiers,
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            state.mouse_inside = false;
            state.pending_inputs.push(InputKind::PointerLeave);
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            let button = match msg {
                WM_LBUTTONDOWN => PointerButton::Primary,
                WM_RBUTTONDOWN => PointerButton::Secondary,
                WM_MBUTTONDOWN => PointerButton::Middle,
                _ => {
                    let xb = ((wparam.0 >> 16) & 0xFFFF) as u16;
                    if xb == 1 {
                        PointerButton::Back
                    } else if xb == 2 {
                        PointerButton::Forward
                    } else {
                        PointerButton::Other(xb)
                    }
                }
            };
            unsafe {
                SetCapture(hwnd);
            }
            state.pending_inputs.push(InputKind::PointerDown {
                position: lparam_client_point(lparam, state.scale),
                button,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => {
            let button = match msg {
                WM_LBUTTONUP => PointerButton::Primary,
                WM_RBUTTONUP => PointerButton::Secondary,
                WM_MBUTTONUP => PointerButton::Middle,
                _ => {
                    let xb = ((wparam.0 >> 16) & 0xFFFF) as u16;
                    if xb == 1 {
                        PointerButton::Back
                    } else if xb == 2 {
                        PointerButton::Forward
                    } else {
                        PointerButton::Other(xb)
                    }
                }
            };
            unsafe {
                let _ = ReleaseCapture();
            }
            state.pending_inputs.push(InputKind::PointerUp {
                position: lparam_client_point(lparam, state.scale),
                button,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let raw_delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32 / WHEEL_DELTA as f32;
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let dpr = state.scale.value().max(1.0);
            let pos = LogicalPoint::new(px(pt.x as f32 / dpr), px(pt.y as f32 / dpr));
            let delta = if msg == WM_MOUSEWHEEL {
                ScrollDelta::Lines {
                    x: 0.0,
                    y: raw_delta * 3.0,
                }
            } else {
                ScrollDelta::Lines {
                    x: raw_delta * 3.0,
                    y: 0.0,
                }
            };
            state.pending_inputs.push(InputKind::Scroll {
                position: pos,
                delta,
                phase: ScrollPhase::Update,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let repeat = ((lparam.0 >> 30) & 1) != 0;
            state.pending_inputs.push(InputKind::Key {
                code: map_vk_to_keycode(vk),
                state: KeyState::Down,
                repeat,
                text: None,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_KEYUP | WM_SYSKEYUP => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            state.pending_inputs.push(InputKind::Key {
                code: map_vk_to_keycode(vk),
                state: KeyState::Up,
                repeat: false,
                text: None,
                modifiers: current_modifiers(),
            });
            LRESULT(0)
        }
        WM_CHAR => {
            let unit = (wparam.0 & 0xFFFF) as u16;
            let ch = if (0xD800..=0xDBFF).contains(&unit) {
                state.high_surrogate = Some(unit);
                None
            } else if (0xDC00..=0xDFFF).contains(&unit) {
                state
                    .high_surrogate
                    .take()
                    .and_then(|hi| char::decode_utf16([hi, unit]).next()?.ok())
            } else {
                state.high_surrogate = None;
                char::from_u32(unit as u32)
            };
            if let Some(c) = ch
                && !c.is_control()
            {
                let modifiers = current_modifiers();
                if !modifiers.primary_command() && !modifiers.contains(Modifiers::ALT) {
                    let mut buf = [0u8; 4];
                    let text = SmolStr::new(c.encode_utf8(&mut buf));
                    state.pending_inputs.push(InputKind::Key {
                        code: KeyCode::Unknown(0),
                        state: KeyState::Down,
                        repeat: false,
                        text: Some(text),
                        modifiers,
                    });
                }
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            state.pending_inputs.push(InputKind::Ime(ImeEvent::Enabled));
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_COMPOSITION => {
            let flags = lparam.0 as u32;
            if (flags & GCS_RESULTSTR.0) != 0
                && let Some(text) = read_ime_string(hwnd, GCS_RESULTSTR)
                && !text.is_empty()
            {
                state.pending_inputs.push(InputKind::Ime(ImeEvent::Commit {
                    text,
                    replace_range: None,
                }));
            }
            if (flags & GCS_COMPSTR.0) != 0
                && let Some(text) = read_ime_string(hwnd, GCS_COMPSTR)
            {
                let len = text.len();
                state
                    .pending_inputs
                    .push(InputKind::Ime(ImeEvent::Preedit(Box::new(ImePreedit {
                        text,
                        cursor: Some(len..len),
                        clauses: SmallVec::new(),
                        replace_range: None,
                    }))));
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_ENDCOMPOSITION => {
            state
                .pending_inputs
                .push(InputKind::Ime(ImeEvent::Disabled));
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            state.close_requested = true;
            state.pending_inputs.push(InputKind::CloseRequested);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::{
        Foundation::{LPARAM, RECT, WPARAM},
        UI::WindowsAndMessaging::{
            GetClientRect, GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION,
            HTCLIENT, HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, SendMessageW,
            WM_NCHITTEST,
        },
    };

    use super::*;

    fn pack_pt(x: i32, y: i32) -> LPARAM {
        LPARAM(((x as u16) as isize) | (((y as u16) as isize) << 16))
    }

    #[test]
    fn borderless_window_has_zero_nc_frame_and_four_edge_resize_hittest() {
        let mut win = Win32Window::create_inner(
            &WindowConfig {
                title: String::from("Kytrix Borderless Test"),
                size: LogicalSize::new(px(900.0), px(640.0)),
                min_size: Some(LogicalSize::new(px(400.0), px(300.0))),
                max_size: None,
                resizable: true,
                decorated: false,
                borderless_chrome: true,
            },
            false,
        )
        .expect("create hidden win32 window");

        let mut wr = RECT::default();
        let mut cr = RECT::default();
        unsafe {
            GetWindowRect(win.hwnd(), &mut wr).expect("GetWindowRect");
            GetClientRect(win.hwnd(), &mut cr).expect("GetClientRect");
        }
        let win_w = wr.right - wr.left;
        let win_h = wr.bottom - wr.top;
        let cli_w = cr.right - cr.left;
        let cli_h = cr.bottom - cr.top;
        assert_eq!(
            win_w, cli_w,
            "borderless window must have zero horizontal NC frame"
        );
        assert_eq!(
            win_h, cli_h,
            "borderless window must have zero vertical NC frame"
        );

        let dpr = win.scale_factor().value().max(1.0);
        let border = (8.0 * dpr).round() as i32;
        win.set_chrome_layout(ChromeLayout {
            titlebar_height: (34.0 * dpr).round() as i32,
            resize_border: border,
            maximize_button_rect: Some([cli_w - 80, 0, 38, 34]),
            drag_rects: vec![[160, 0, 200, 34]],
        });

        let hit = |dx: i32, dy: i32| -> u32 {
            unsafe {
                SendMessageW(
                    win.hwnd(),
                    WM_NCHITTEST,
                    Some(WPARAM(0)),
                    Some(pack_pt(wr.left + dx, wr.top + dy)),
                )
                .0 as u32
            }
        };

        assert_eq!(hit(2, 2), HTTOPLEFT);
        assert_eq!(hit(win_w - 2, 2), HTTOPRIGHT);
        assert_eq!(hit(2, win_h - 2), HTBOTTOMLEFT);
        assert_eq!(hit(win_w - 2, win_h - 2), HTBOTTOMRIGHT);
        assert_eq!(hit(2, win_h / 2), HTLEFT);
        assert_eq!(hit(win_w - 2, win_h / 2), HTRIGHT);
        assert_eq!(hit(win_w / 2, 2), HTTOP);
        assert_eq!(hit(win_w / 2, win_h - 2), HTBOTTOM);
        assert_eq!(hit(200, 18), HTCAPTION);
        assert_eq!(hit(cli_w - 60, 18), HTMAXBUTTON);
        assert_eq!(hit(win_w / 2, win_h / 2), HTCLIENT);
    }
}

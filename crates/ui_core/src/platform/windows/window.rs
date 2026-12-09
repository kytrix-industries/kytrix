use std::num::NonZeroIsize;

use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, InvalidateRect},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW,
                DestroyWindow, GWLP_USERDATA, GetClientRect, IDC_ARROW, IDC_CROSS, IDC_HAND,
                IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE,
                LoadCursorW, RegisterClassW, SW_SHOW, SetCursor, SetWindowLongPtrW, SetWindowTextW,
                ShowWindow, WM_CLOSE, WM_DPICHANGED, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST,
                WM_SIZE, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
            },
        },
    },
    core::PCWSTR,
};

use crate::{
    error::PlatformError,
    event::InputKind,
    math::{LogicalRect, LogicalSize, ScaleFactor, px},
    platform::{
        PlatformWindow, WindowConfig,
        windows::{
            chrome::{ChromeLayout, extend_frame_into_client, handle_nccalcsize, handle_nchittest},
            tsf::TsfBridge,
        },
    },
    style::Cursor,
};

struct Win32WindowState {
    borderless_chrome: bool,
    chrome: ChromeLayout,
    pending_inputs: Vec<InputKind>,
    size: LogicalSize,
    scale: ScaleFactor,
    close_requested: bool,
}

pub struct Win32Window {
    hwnd: HWND,
    hinstance: isize,
    state_ptr: *mut Win32WindowState,
    tsf: TsfBridge,
}

impl Win32Window {
    pub fn create(config: &WindowConfig) -> Result<Self, PlatformError> {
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
        let state = Box::new(Win32WindowState {
            borderless_chrome: config.borderless_chrome,
            chrome: ChromeLayout {
                titlebar_height: if config.borderless_chrome { 36 } else { 0 },
                resize_border: if config.resizable { 6 } else { 0 },
                maximize_button_rect: None,
            },
            pending_inputs: Vec::with_capacity(32),
            size: config.size,
            scale: ScaleFactor::ONE,
            close_requested: false,
        });
        let state_ptr = Box::into_raw(state);

        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                config.size.width.value().round().max(1.0) as i32,
                config.size.height.value().round().max(1.0) as i32,
                None,
                None,
                Some(hinstance.into()),
                None,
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
            if dpi > 0 {
                (*state_ptr).scale = ScaleFactor::new(dpi as f32 / 96.0);
            }
            if config.borderless_chrome {
                extend_frame_into_client(hwnd);
            }
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        Ok(Self {
            hwnd,
            hinstance: hinstance.0 as isize,
            state_ptr,
            tsf: TsfBridge::new(),
        })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn tsf_mut(&mut self) -> &mut TsfBridge {
        &mut self.tsf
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

    fn set_ime_spot(&mut self, rect: LogicalRect) {
        self.tsf.set_caret_rect(rect);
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

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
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
        WM_NCCALCSIZE if state.borderless_chrome => {
            handle_nccalcsize(hwnd, wparam.0 != 0, lparam.0)
        }
        WM_NCHITTEST if state.borderless_chrome => {
            let pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            if let Some(hit) = handle_nchittest(hwnd, pt, state.chrome) {
                return hit;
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
            LRESULT(0)
        }
        WM_SIZE => {
            let w_px = (lparam.0 & 0xFFFF) as u32;
            let h_px = ((lparam.0 >> 16) & 0xFFFF) as u32;
            let dpr = state.scale.value().max(1.0);
            state.size =
                LogicalSize::new(px(w_px.max(1) as f32 / dpr), px(h_px.max(1) as f32 / dpr));
            state.pending_inputs.push(InputKind::WindowResized {
                size: state.size,
                scale: state.scale,
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            state.close_requested = true;
            state.pending_inputs.push(InputKind::CloseRequested);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

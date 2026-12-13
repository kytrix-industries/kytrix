use std::{ffi::c_void, num::NonZeroIsize};

use accesskit::ActionRequest;
use parking_lot::Mutex;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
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
    app::Window,
    error::{EngineError, PlatformError, RenderError},
    event::{
        Appearance, EditorImeSnapshot, ImeEvent, InputKind, KeyCode, KeyState, Modifiers,
        PointerButton, ScrollPhase,
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::{
        host::open_external_url,
        scroll::{WIN32_DEFAULT_WHEEL_CHARS, WIN32_DEFAULT_WHEEL_LINES, normalize_win32_wheel},
        types::{ChromeLayout, Clipboard, PlatformHost},
        windows::{
            a11y::Win32A11yAdapter,
            chrome::{
                apply_immersive_dark_mode, configure_borderless_frame, handle_nccalcsize,
                handle_nchittest,
            },
            clipboard::Win32Clipboard,
            cursor::Win32CursorBank,
            event_loop::Win32EventLoop,
            ime::{cancel_ime, handle_ime_composition, sync_ime_snapshot},
        },
    },
    render::wgpu_backend::{WgpuBackendMode, WgpuRenderer},
    runtime::{
        desktop::DesktopApp,
        types::{Dispatcher, WindowConfig, WindowDelegate},
    },
    style::Cursor,
};

static SHOW_WINDOW_FN: Mutex<fn(HWND, SHOW_WINDOW_CMD)> = Mutex::new(real_show_window);
static DARK_MODE_FN: Mutex<fn() -> bool> = Mutex::new(real_is_system_dark_mode);
static WHEEL_SETTINGS_FN: Mutex<fn() -> (u32, u32)> = Mutex::new(real_system_wheel_scroll_settings);

pub(crate) fn real_show_window(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
    unsafe {
        let _ = ShowWindow(hwnd, cmd);
    }
}

fn show_window(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
    let f = *SHOW_WINDOW_FN.lock();
    f(hwnd, cmd);
}

#[cfg(test)]
pub(crate) fn replace_show_window(f: fn(HWND, SHOW_WINDOW_CMD)) -> fn(HWND, SHOW_WINDOW_CMD) {
    std::mem::replace(&mut *SHOW_WINDOW_FN.lock(), f)
}

#[cfg(test)]
pub(crate) fn replace_dark_mode_reader(f: fn() -> bool) -> fn() -> bool {
    std::mem::replace(&mut *DARK_MODE_FN.lock(), f)
}

#[cfg(test)]
pub(crate) fn replace_wheel_settings_reader(f: fn() -> (u32, u32)) -> fn() -> (u32, u32) {
    std::mem::replace(&mut *WHEEL_SETTINGS_FN.lock(), f)
}

pub(crate) fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(crate) fn init_dpi_and_class(
    cls_name: &str,
    style: WNDCLASS_STYLES,
    wnd_proc: WNDPROC,
) -> (HMODULE, Vec<u16>) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let hinst = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let hicon = unsafe { LoadIconW(Some(hinst.into()), PCWSTR(1 as *const u16)) }.unwrap_or_default();
    let cls = to_wide(cls_name);
    let wc = WNDCLASSW {
        style,
        lpfnWndProc: wnd_proc,
        hInstance: hinst.into(),
        hIcon: hicon,
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    (hinst, cls)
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
    nc_size_delta: (i32, i32),
    cursor: Cursor,
    cursors: Win32CursorBank,
    last_hittest: u32,
    nc_max_pressed: bool,
    nc_max_hovered: bool,
    nc_mouse_tracked: bool,
    mouse_inside: bool,
    mouse_captured: bool,
    pressed_buttons: u8,
    window_focused: bool,
    high_surrogate: Option<u16>,
    last_dark_mode: bool,
    wheel_scroll_lines: u32,
    wheel_scroll_chars: u32,
    close_requested: bool,
    live_resize_cb: Option<*mut dyn FnMut(LogicalSize, ScaleFactor) -> ChromeLayout>,
    in_live_resize: bool,
    a11y: Option<Win32A11yAdapter>,
}

struct StateResetGuard(*mut Win32WindowState, bool);
impl Drop for StateResetGuard {
    fn drop(&mut self) {
        unsafe {
            if self.1 {
                (*self.0).live_resize_cb = None;
            } else {
                (*self.0).in_live_resize = false;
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
    pub fn create(config: &WindowConfig, dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        Self::create_inner(config, dispatcher, true)
    }
    pub fn create_hidden(
        config: &WindowConfig,
        dispatcher: Dispatcher,
    ) -> Result<Self, PlatformError> {
        Self::create_inner(config, dispatcher, false)
    }

    fn create_inner(
        cfg: &WindowConfig,
        dispatcher: Dispatcher,
        show: bool,
    ) -> Result<Self, PlatformError> {
        let (hinst, cls) = init_dpi_and_class(
            "KytrixWindowClass",
            CS_HREDRAW | CS_VREDRAW,
            Some(window_proc),
        );
        Self::create_with_class(cfg, dispatcher, show, hinst, &cls)
    }

    pub(crate) fn create_with_class(
        cfg: &WindowConfig,
        dispatcher: Dispatcher,
        show: bool,
        hinst: HMODULE,
        cls: &[u16],
    ) -> Result<Self, PlatformError> {
        let (title_w, dark, (wheel_scroll_lines, wheel_scroll_chars)) = (
            to_wide(&cfg.title),
            is_system_dark_mode(),
            system_wheel_scroll_settings(),
        );
        let state_ptr = Box::into_raw(Box::new(Win32WindowState {
            borderless_chrome: cfg.borderless_chrome,
            min_size: cfg.min_size,
            max_size: cfg.max_size,
            pending_inputs: Vec::with_capacity(64),
            size: cfg.size,
            last_hittest: HTCLIENT,
            last_dark_mode: dark,
            wheel_scroll_lines,
            wheel_scroll_chars,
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
            st.a11y = Some(Win32A11yAdapter::new(hwnd, false, dispatcher));
        }
        if cfg.borderless_chrome {
            configure_borderless_frame(hwnd, dark);
        }
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            let nc_delta = measure_nc_size_delta(hwnd);
            (*state_ptr).nc_size_delta = nc_delta;
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                (cfg.size.width.0 * dpr).round().max(1.0) as i32 + nc_delta.0,
                (cfg.size.height.0 * dpr).round().max(1.0) as i32 + nc_delta.1,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
            (*state_ptr).pending_inputs.clear();
        }
        if show {
            show_window(hwnd, SW_SHOW);
        }
        Ok(Self {
            hwnd,
            hinstance: hinst.0 as isize,
            state_ptr,
            ime_active: true,
            ime_editor_id: None,
        })
    }

    pub fn raw_display_handle(&self) -> RawDisplayHandle {
        RawDisplayHandle::Windows(WindowsDisplayHandle::new())
    }

    pub fn raw_window_handle(&self) -> Result<RawWindowHandle, PlatformError> {
        win32_raw_window_handle(self.hwnd, self.hinstance)
    }

    pub fn size(&self) -> LogicalSize {
        client_logical_size(self.hwnd, unsafe { (*self.state_ptr).size })
    }

    pub fn scale_factor(&self) -> ScaleFactor {
        dpi_scale(self.hwnd)
    }

    pub fn refresh_rate_hz(&self) -> f64 {
        display_refresh_rate_hz(PCWSTR::null(), 24)
    }

    pub fn set_title(&self, title: &str) {
        let wide = to_wide(title);
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
    }

    pub fn set_cursor(&mut self, cursor: Cursor) {
        unsafe {
            let st = &mut *self.state_ptr;
            if std::mem::replace(&mut st.cursor, cursor) != cursor && st.last_hittest == HTCLIENT {
                let scale = st.scale;
                st.cursors.apply(cursor, scale);
            }
        }
    }

    pub fn close(&mut self) {
        unsafe { (*self.state_ptr).close_requested = true };
    }

    pub fn set_dark_mode(&self, dark: bool) {
        apply_immersive_dark_mode(self.hwnd, dark);
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn minimize(&self) {
        show_window(self.hwnd, SW_MINIMIZE);
    }

    pub fn toggle_maximize(&self) {
        toggle_zoom(self.hwnd);
    }

    pub fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.hwnd).as_bool() }
    }

    pub fn close_requested(&self) -> bool {
        unsafe { (*self.state_ptr).close_requested }
    }

    pub fn pump_with_live_resize(
        &mut self,
        event_loop: &Win32EventLoop,
        on_resize: &mut dyn FnMut(LogicalSize, ScaleFactor) -> ChromeLayout,
    ) -> bool {
        let cb: *mut dyn FnMut(LogicalSize, ScaleFactor) -> ChromeLayout = unsafe {
            std::mem::transmute::<
                *mut (dyn FnMut(LogicalSize, ScaleFactor) -> ChromeLayout + '_),
                *mut (dyn FnMut(LogicalSize, ScaleFactor) -> ChromeLayout + 'static),
            >(on_resize as *mut _)
        };
        unsafe { (*self.state_ptr).live_resize_cb = Some(cb) };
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

    pub fn sync_a11y(&mut self, window: &mut Window) {
        unsafe { (*self.state_ptr).a11y.as_mut().expect("a11y adapter") }.sync_window(window);
    }

    pub fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        unsafe { (*self.state_ptr).a11y.as_mut().expect("a11y adapter") }.drain_actions()
    }

    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        unsafe { (*self.state_ptr).chrome = chrome };
    }

    pub fn drain_inputs(&mut self) -> Vec<InputKind> {
        let out = unsafe { std::mem::take(&mut (*self.state_ptr).pending_inputs) };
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
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            drop(Box::from_raw(self.state_ptr));
            self.state_ptr = std::ptr::null_mut();
        }
    }
}

pub(crate) struct Win32Host {
    event_loop: Win32EventLoop,
    window: Win32Window,
    clipboard: Win32Clipboard,
}

impl Win32Host {
    pub(crate) fn create_with(
        make_loop: &mut dyn FnMut(Dispatcher) -> Result<Win32EventLoop, PlatformError>,
        make_window: &mut dyn FnMut(Dispatcher) -> Result<Win32Window, PlatformError>,
    ) -> Result<Self, PlatformError> {
        let dispatcher = Dispatcher::new();
        let event_loop = make_loop(dispatcher.clone())?;
        let window = make_window(dispatcher)?;
        let clipboard = Win32Clipboard::new(window.hwnd());
        Ok(Self {
            event_loop,
            window,
            clipboard,
        })
    }

    pub(crate) fn create(config: &WindowConfig, show: bool) -> Result<Self, PlatformError> {
        Self::create_with(&mut Win32EventLoop::new, &mut |d| {
            if show {
                Win32Window::create(config, d)
            } else {
                Win32Window::create_hidden(config, d)
            }
        })
    }

    pub(crate) fn window(&self) -> &Win32Window {
        &self.window
    }
}

impl PlatformHost for Win32Host {
    fn size(&self) -> LogicalSize {
        self.window.size()
    }
    fn scale_factor(&self) -> ScaleFactor {
        self.window.scale_factor()
    }
    fn refresh_rate_hz(&self) -> f64 {
        self.window.refresh_rate_hz()
    }
    fn is_maximized(&self) -> bool {
        self.window.is_maximized()
    }
    fn close_requested(&self) -> bool {
        self.window.close_requested()
    }
    fn uses_macos_chrome(&self) -> bool {
        false
    }
    fn dispatcher(&self) -> Dispatcher {
        self.event_loop.dispatcher().clone()
    }
    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        Box::new(Win32Clipboard::new(self.window.hwnd()))
    }
    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.clipboard.set_text(text)
    }
    fn open_external_url(&mut self, url: &str) {
        open_external_url(url);
    }
    fn set_title(&mut self, title: &str) {
        self.window.set_title(title);
    }
    fn set_dark_mode(&mut self, dark: bool) {
        self.window.set_dark_mode(dark);
    }
    fn set_cursor(&mut self, cursor: Cursor) {
        self.window.set_cursor(cursor);
    }
    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.window.set_chrome_layout(chrome);
    }
    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        self.window.sync_ime_state(snapshot);
    }
    fn sync_a11y(&mut self, window: &mut Window) {
        self.window.sync_a11y(window);
    }
    fn drain_inputs(&mut self) -> Vec<InputKind> {
        self.window.drain_inputs()
    }
    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.window.drain_a11y_actions()
    }
    fn pump_with_live_resize(
        &mut self,
        on_resize: &mut dyn FnMut(LogicalSize, ScaleFactor) -> ChromeLayout,
    ) -> bool {
        self.window
            .pump_with_live_resize(&self.event_loop, on_resize)
    }
    fn minimize(&mut self) {
        self.window.minimize();
    }
    fn toggle_maximize(&mut self) {
        self.window.toggle_maximize();
    }
    fn close(&mut self) {
        self.window.close();
    }
    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        self.event_loop.wait_for_next_frame(active, timeout_ms);
    }
}

pub(crate) fn run_desktop_with<D: WindowDelegate>(
    config: WindowConfig,
    delegate: &mut D,
    make_host: &mut dyn FnMut(&WindowConfig) -> Result<Win32Host, PlatformError>,
    make_handle: &mut dyn FnMut(&Win32Window) -> Result<RawWindowHandle, PlatformError>,
    make_renderer: &mut dyn FnMut(
        RawDisplayHandle,
        RawWindowHandle,
        LogicalSize,
        ScaleFactor,
    ) -> Result<WgpuRenderer, RenderError>,
) -> Result<(), EngineError> {
    let mut host = make_host(&config)?;
    let mut renderer = make_renderer(
        host.window().raw_display_handle(),
        make_handle(host.window())?,
        host.size(),
        host.scale_factor(),
    )?;
    DesktopApp::run_with_host(&mut host, &mut renderer, &config, delegate)
}

pub(crate) fn run_desktop<D: WindowDelegate>(
    config: WindowConfig,
    delegate: &mut D,
) -> Result<(), EngineError> {
    run_desktop_with(
        config,
        delegate,
        &mut |cfg| Win32Host::create(cfg, true),
        &mut Win32Window::raw_window_handle,
        &mut |display, window, size, scale| {
            WgpuRenderer::new_for_handles(display, window, size, scale, WgpuBackendMode::Auto, true)
        },
    )
}

pub(crate) fn win32_raw_window_handle(
    hwnd: HWND,
    hinstance: isize,
) -> Result<RawWindowHandle, PlatformError> {
    let hwnd = NonZeroIsize::new(hwnd.0 as isize)
        .ok_or_else(|| PlatformError::WindowCreate("null HWND".into()))?;
    let mut h = Win32WindowHandle::new(hwnd);
    h.hinstance = NonZeroIsize::new(hinstance);
    Ok(RawWindowHandle::Win32(h))
}

pub(crate) fn measure_nc_size_delta(hwnd: HWND) -> (i32, i32) {
    let mut wr = RECT::default();
    let mut cr = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wr).is_ok() && GetClientRect(hwnd, &mut cr).is_ok() } {
        let dw = (wr.right - wr.left) - (cr.right - cr.left);
        let dh = (wr.bottom - wr.top) - (cr.bottom - cr.top);
        (dw.max(0), dh.max(0))
    } else {
        (0, 0)
    }
}

pub(crate) fn client_logical_size(hwnd: HWND, fallback: LogicalSize) -> LogicalSize {
    let mut rc = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
        let dpr = dpi_scale(hwnd).value().max(1.0);
        LogicalSize::new(
            px((rc.right - rc.left).max(1) as f32 / dpr),
            px((rc.bottom - rc.top).max(1) as f32 / dpr),
        )
    } else {
        fallback
    }
}

pub(crate) fn display_refresh_rate_hz(device: PCWSTR, min_hz: u32) -> f64 {
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    if unsafe { EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool()
        && dm.dmDisplayFrequency >= min_hz
    {
        dm.dmDisplayFrequency as f64
    } else {
        60.0
    }
}

pub(crate) fn read_hkcu_dword_is_dark(sub_key: &str, value_name: &str) -> bool {
    let (sub, val) = (to_wide(sub_key), to_wide(value_name));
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

fn real_is_system_dark_mode() -> bool {
    read_hkcu_dword_is_dark(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
        "AppsUseLightTheme",
    )
}

fn is_system_dark_mode() -> bool {
    let f = *DARK_MODE_FN.lock();
    f()
}

fn query_spi_u32(action: SYSTEM_PARAMETERS_INFO_ACTION, fallback: u32) -> u32 {
    let mut value = fallback;
    let ok = unsafe {
        SystemParametersInfoW(
            action,
            0,
            Some((&mut value as *mut u32).cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_ok() { value } else { fallback }
}

pub(crate) fn real_system_wheel_scroll_settings() -> (u32, u32) {
    (
        query_spi_u32(SPI_GETWHEELSCROLLLINES, WIN32_DEFAULT_WHEEL_LINES),
        query_spi_u32(SPI_GETWHEELSCROLLCHARS, WIN32_DEFAULT_WHEEL_CHARS),
    )
}

fn system_wheel_scroll_settings() -> (u32, u32) {
    let f = *WHEEL_SETTINGS_FN.lock();
    f()
}

pub(crate) fn dpi_scale(hwnd: HWND) -> ScaleFactor {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi > 0 {
        ScaleFactor::new(dpi as f32 / 96.0)
    } else {
        ScaleFactor::ONE
    }
}

fn toggle_zoom(hwnd: HWND) {
    let cmd = if unsafe { IsZoomed(hwnd).as_bool() } {
        SW_RESTORE
    } else {
        SW_MAXIMIZE
    };
    show_window(hwnd, cmd);
}

pub(crate) fn modifiers_from_key_state(is_down: &mut dyn FnMut(VIRTUAL_KEY) -> bool) -> Modifiers {
    [
        (VK_SHIFT, Modifiers::SHIFT),
        (VK_CONTROL, Modifiers::CTRL),
        (VK_MENU, Modifiers::ALT),
        (VK_LWIN, Modifiers::META),
        (VK_RWIN, Modifiers::META),
    ]
    .into_iter()
    .filter(|(k, _)| is_down(*k))
    .fold(Modifiers::empty(), |m, (_, f)| m | f)
}

fn current_modifiers() -> Modifiers {
    modifiers_from_key_state(&mut |k| (unsafe { GetKeyState(k.0 as i32) } as u16 & 0x8000) != 0)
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

pub(crate) fn pointer_btn(msg: u32, wp: WPARAM) -> (PointerButton, u8) {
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

pub(crate) fn decode_utf16_unit(high_surrogate: &mut Option<u16>, unit: u16) -> Option<char> {
    if (0xD800..=0xDBFF).contains(&unit) {
        *high_surrogate = Some(unit);
        None
    } else if (0xDC00..=0xDFFF).contains(&unit) {
        high_surrogate.take().and_then(|hi| {
            let cp = 0x10000 + (((hi as u32 - 0xD800) << 10) | (unit as u32 - 0xDC00));
            char::from_u32(cp)
        })
    } else {
        *high_surrogate = None;
        char::from_u32(unit as u32)
    }
}

pub(crate) fn map_vk_to_keycode(vk: u16) -> KeyCode {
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
        WM_GETOBJECT => {
            if let Some(res) = st!(s => s.a11y.as_mut().and_then(|a| a.handle_wm_getobject(wp, lp)))
            {
                return res;
            }
            return def();
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCCALCSIZE if borderless => return handle_nccalcsize(hwnd, wp, lp),
        WM_NCHITTEST if borderless => {
            let chrome = st!(s => s.chrome.clone());
            let hit = handle_nchittest(hwnd, lp, &chrome);
            st!(s => s.last_hittest = hit.0 as u32);
            return hit;
        }
        WM_NCMOUSEMOVE if borderless => {
            let need_track = if wp.0 as u32 == HTMAXBUTTON {
                let (x, y) = lparam_xy(lp);
                let mut pt = POINT { x, y };
                let ok = unsafe { ScreenToClient(hwnd, &mut pt).as_bool() };
                let modifiers = current_modifiers();
                st!(s => {
                    if ok {
                        let dpr = s.scale.value().max(1.0);
                        let position =
                            LogicalPoint::new(px(pt.x as f32 / dpr), px(pt.y as f32 / dpr));
                        let was_any = s.mouse_inside || s.nc_max_hovered;
                        s.nc_max_hovered = true;
                        if !was_any {
                            s.pending_inputs.push(InputKind::PointerEnter {
                                position,
                                modifiers,
                            });
                        }
                        s.pending_inputs.push(InputKind::PointerMove {
                            position,
                            modifiers,
                        });
                    }
                    !std::mem::replace(&mut s.nc_mouse_tracked, true)
                })
            } else {
                st!(s => {
                    s.nc_max_pressed = false;
                    if std::mem::take(&mut s.nc_max_hovered) && !s.mouse_inside {
                        s.pending_inputs.push(InputKind::PointerLeave);
                    }
                    false
                })
            };
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_NONCLIENT | TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
            }
            return def();
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONUP if borderless && wp.0 as u32 == HTMAXBUTTON => {
            if msg == WM_NCLBUTTONDOWN {
                st!(s => s.nc_max_pressed = true);
            } else if st!(s => std::mem::take(&mut s.nc_max_pressed)) {
                toggle_zoom(hwnd);
            }
        }
        WM_NCMOUSELEAVE => {
            st!(s => {
                s.nc_max_pressed = false;
                s.nc_mouse_tracked = false;
                if std::mem::take(&mut s.nc_max_hovered) && !s.mouse_inside {
                    s.pending_inputs.push(InputKind::PointerLeave);
                }
            });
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
            let (dpr, min_sz, max_sz, (nc_w, nc_h)) =
                st!(s => (s.scale.value().max(1.0), s.min_size, s.max_size, s.nc_size_delta));
            let mmi = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
            let pt = |s: LogicalSize| POINT {
                x: (s.width.0 * dpr).round() as i32 + nc_w,
                y: (s.height.0 * dpr).round() as i32 + nc_h,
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
            let handled = st!(s => {
                s.last_hittest = ht;
                if ht == HTCLIENT {
                    let (cursor, scale) = (s.cursor, s.scale);
                    s.cursors.apply(cursor, scale);
                    true
                } else {
                    false
                }
            });
            return if handled { LRESULT(1) } else { def() };
        }
        WM_DPICHANGED => {
            let dpi = (wp.0 & 0xFFFF) as u32;
            if dpi > 0 {
                let scale = ScaleFactor::new(dpi as f32 / 96.0);
                st!(s => {
                    s.scale = scale;
                    s.pending_inputs.push(InputKind::WindowScaleChanged { scale });
                    if s.last_hittest == HTCLIENT
                        && matches!(s.cursor, Cursor::Grab | Cursor::Grabbing | Cursor::RowResize)
                    {
                        let cursor = s.cursor;
                        s.cursors.apply(cursor, scale);
                    }
                });
            }
            let zoomed = unsafe {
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
                IsZoomed(hwnd).as_bool()
            };
            if !zoomed {
                let nc_delta = measure_nc_size_delta(hwnd);
                st!(s => s.nc_size_delta = nc_delta);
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
                let next_chrome = unsafe { (*cb)(size, scale) };
                st!(s => s.chrome = next_chrome);
            }
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = msg == WM_SETFOCUS;
            st!(s => {
                s.window_focused = focused;
                if !focused {
                    s.nc_max_pressed = false;
                    s.nc_max_hovered = false;
                }
                s.pending_inputs.push(InputKind::WindowFocusChanged { focused });
                s.a11y.iter_mut().for_each(|a| a.update_window_focus(focused));
            });
        }
        WM_SETTINGCHANGE => {
            let dark = is_system_dark_mode();
            let (wheel_lines, wheel_chars) = system_wheel_scroll_settings();
            st!(s => {
                s.wheel_scroll_lines = wheel_lines;
                s.wheel_scroll_chars = wheel_chars;
                if dark != s.last_dark_mode {
                    s.last_dark_mode = dark;
                    s.pending_inputs.push(InputKind::AppearanceChanged(if dark { Appearance::Dark } else { Appearance::Light }));
                }
            });
            return def();
        }
        WM_MOUSEMOVE => {
            let modifiers = current_modifiers();
            let entered = st!(s => {
                let position = lparam_pt(lp, s.scale);
                let was_any = s.mouse_inside || s.nc_max_hovered;
                let entered = !std::mem::replace(&mut s.mouse_inside, true);
                s.nc_max_hovered = false;
                if !was_any {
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
            st!(s => {
                s.mouse_inside = false;
                if !s.nc_max_hovered {
                    s.pending_inputs.push(InputKind::PointerLeave);
                }
            });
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
            let raw_delta = ((wp.0 >> 16) & 0xFFFF) as i16;
            let is_horizontal = msg == WM_MOUSEHWHEEL;
            let (lines, chars) = st!(s => (s.wheel_scroll_lines, s.wheel_scroll_chars));
            let Some(delta) = normalize_win32_wheel(is_horizontal, raw_delta, lines, chars) else {
                return LRESULT(0);
            };
            let (x, y) = lparam_xy(lp);
            let mut pt = POINT { x, y };
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let modifiers = current_modifiers();
            st!(s => {
                let dpr = s.scale.value().max(1.0);
                s.pending_inputs.push(InputKind::Scroll {
                    position: LogicalPoint::new(px(pt.x as f32 / dpr), px(pt.y as f32 / dpr)),
                    delta,
                    phase: ScrollPhase::Update,
                    modifiers,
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
                let ch = decode_utf16_unit(&mut s.high_surrogate, unit);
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

use std::{
    ffi::c_void,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use accesskit::{ActionRequest, TreeUpdate};
use arc_swap::ArcSwap;
use parking_lot::Mutex;
use smol_str::SmolStr;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            Registry::*,
            Threading::GetCurrentThreadId,
        },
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
        PointerButton, ScrollDelta, ScrollPhase,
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
            dcomp::set_compositor_clock_boost,
            event_loop::{EventHandleSlot, Win32EventLoop, compute_jit_sample_hold_ms},
            ime::{cancel_ime, handle_ime_composition, sync_ime_snapshot},
        },
    },
    render::{capacity::BackendMode, d3d12::renderer::D3d12Renderer},
    runtime::{
        desktop::DesktopApp,
        types::{Dispatcher, WindowConfig, WindowDelegate},
    },
    style::Cursor,
};

pub(crate) const WM_UI_CMD: u32 = WM_APP + 0x42;
pub(crate) const WM_UI_SHUTDOWN: u32 = WM_APP + 0x43;
pub(crate) const KYTRIX_CANVAS_BG_COLORREF: u32 = 0x001C_1818;
pub(crate) const KYTRIX_CANVAS_LIGHT_BG_COLORREF: u32 = 0x00F6_F4F4;
static DARK_BG_BRUSH: OnceLock<usize> = OnceLock::new();
static LIGHT_BG_BRUSH: OnceLock<usize> = OnceLock::new();

fn canvas_brush(dark_mode: bool) -> HBRUSH {
    let raw = if dark_mode {
        *DARK_BG_BRUSH.get_or_init(|| {
            unsafe { CreateSolidBrush(COLORREF(KYTRIX_CANVAS_BG_COLORREF)) }.0 as usize
        })
    } else {
        *LIGHT_BG_BRUSH.get_or_init(|| {
            unsafe { CreateSolidBrush(COLORREF(KYTRIX_CANVAS_LIGHT_BG_COLORREF)) }.0 as usize
        })
    };
    HBRUSH(raw as *mut c_void)
}

#[cfg(test)]
pub(crate) static WIN32_GUI_TEST_LOCK: Mutex<()> = Mutex::new(());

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
    let hicon = unsafe { LoadIconW(Some(hinst.into()), PCWSTR(std::ptr::without_provenance(1))) }
        .unwrap_or_default();
    let cls = to_wide(cls_name);
    let wc = WNDCLASSW {
        style,
        lpfnWndProc: wnd_proc,
        hInstance: hinst.into(),
        hIcon: hicon,
        hbrBackground: HBRUSH::default(),
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
    (hinst, cls)
}

#[derive(Clone, Copy, Debug)]
struct Win32Geometry {
    size: LogicalSize,
    scale: ScaleFactor,
    generation: u64,
}

pub(crate) enum HwndCommand {
    SetTitle(String),
    SetDarkMode(bool),
    SetCursor(Cursor),
    SyncIme(Option<EditorImeSnapshot>),
    PushA11yUpdate(TreeUpdate),
    Minimize,
    ToggleMaximize,
}

pub(crate) struct Win32SharedBridge {
    chrome: ArcSwap<ChromeLayout>,
    geometry: Mutex<Win32Geometry>,
    pending_inputs: Mutex<Vec<InputKind>>,
    pending_commands: Mutex<Vec<HwndCommand>>,
    cmd_posted: AtomicBool,
    maximized: AtomicBool,
    minimized: AtomicBool,
    close_requested: AtomicBool,
    modal_depth: AtomicU32,
    alive: AtomicBool,
    refresh_rate_bits: AtomicU64,
    wake_slot: Arc<EventHandleSlot>,
    close_slot: Arc<EventHandleSlot>,
    wake_signaled: AtomicBool,
    a11y_activated: Arc<AtomicBool>,
    a11y_actions: Arc<Mutex<Vec<ActionRequest>>>,
}

impl Win32SharedBridge {
    pub(crate) fn new(
        initial_size: LogicalSize,
        initial_scale: ScaleFactor,
        wake_slot: Arc<EventHandleSlot>,
        close_slot: Arc<EventHandleSlot>,
    ) -> Self {
        Self {
            chrome: ArcSwap::from_pointee(ChromeLayout::default()),
            geometry: Mutex::new(Win32Geometry {
                size: initial_size,
                scale: initial_scale,
                generation: 0,
            }),
            pending_inputs: Mutex::new(Vec::with_capacity(64)),
            pending_commands: Mutex::new(Vec::with_capacity(16)),
            cmd_posted: AtomicBool::new(false),
            maximized: AtomicBool::new(false),
            minimized: AtomicBool::new(false),
            close_requested: AtomicBool::new(false),
            modal_depth: AtomicU32::new(0),
            alive: AtomicBool::new(true),
            refresh_rate_bits: AtomicU64::new(60.0f64.to_bits()),
            wake_slot,
            close_slot,
            wake_signaled: AtomicBool::new(false),
            a11y_activated: Arc::new(AtomicBool::new(false)),
            a11y_actions: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn detach_events(&self) {
        self.wake_slot.invalidate_and_close();
        self.close_slot.invalidate_and_close();
    }

    fn signal_wake(&self) {
        if !self.wake_signaled.swap(true, Ordering::AcqRel) {
            self.wake_slot.signal();
        }
    }

    fn signal_close(&self) {
        self.close_slot.signal();
    }

    pub(crate) fn update_refresh_rate(&self, hz: f64) {
        let valid = if hz.is_finite() && hz >= 24.0 {
            hz
        } else {
            60.0
        };
        self.refresh_rate_bits
            .store(valid.to_bits(), Ordering::Release);
    }

    pub(crate) fn refresh_rate_hz(&self) -> f64 {
        f64::from_bits(self.refresh_rate_bits.load(Ordering::Acquire))
    }

    pub(crate) fn has_pending_work(&self, last_geom_gen: u64) -> bool {
        !self.pending_inputs.lock().is_empty() || self.geometry.lock().generation != last_geom_gen
    }

    fn enter_modal_loop(&self) {
        self.modal_depth.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn exit_modal_loop(&self) {
        if self.modal_depth.load(Ordering::Acquire) > 0 {
            self.modal_depth.fetch_sub(1, Ordering::AcqRel);
        }
    }

    pub(crate) fn is_in_modal_loop(&self) -> bool {
        self.modal_depth.load(Ordering::Acquire) > 0
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    pub(crate) fn push_input(&self, input: InputKind) {
        let mut q = self.pending_inputs.lock();
        let mut merged = false;
        if let Some(last) = q.last_mut() {
            match (last, &input) {
                (
                    InputKind::PointerMove {
                        position: prev_pos,
                        modifiers: prev_mod,
                    },
                    InputKind::PointerMove {
                        position,
                        modifiers,
                    },
                ) if *prev_mod == *modifiers => {
                    *prev_pos = *position;
                    merged = true;
                }
                (
                    InputKind::Scroll {
                        position: prev_pos,
                        delta: prev_delta,
                        phase: ScrollPhase::Update,
                        modifiers: prev_mod,
                    },
                    InputKind::Scroll {
                        position,
                        delta,
                        phase: ScrollPhase::Update,
                        modifiers,
                    },
                ) if *prev_mod == *modifiers => {
                    if try_coalesce_scroll_delta(prev_delta, *delta) {
                        *prev_pos = *position;
                        merged = true;
                    }
                }
                _ => {}
            }
        }
        if !merged {
            q.push(input);
        }
        drop(q);
        self.signal_wake();
    }

    pub(crate) fn extend_inputs(&self, items: Vec<InputKind>) {
        if items.is_empty() {
            return;
        }
        self.pending_inputs.lock().extend(items);
        self.signal_wake();
    }

    fn update_geometry(&self, size: LogicalSize, scale: ScaleFactor) {
        let mut g = self.geometry.lock();
        if g.size != size || g.scale != scale {
            g.size = size;
            g.scale = scale;
            g.generation = g.generation.wrapping_add(1).max(1);
            drop(g);
            self.signal_wake();
        }
    }

    fn reset_after_create(
        &self,
        size: LogicalSize,
        scale: ScaleFactor,
        maximized: bool,
        minimized: bool,
    ) -> (u64, ScaleFactor) {
        self.pending_inputs.lock().clear();
        self.maximized.store(maximized, Ordering::Release);
        self.minimized.store(minimized, Ordering::Release);
        let mut g = self.geometry.lock();
        g.size = size;
        g.scale = scale;
        g.generation = 0;
        (g.generation, g.scale)
    }

    pub(crate) fn set_chrome_layout(&self, chrome: ChromeLayout) {
        self.chrome.store(Arc::new(chrome));
    }

    #[cfg(test)]
    pub(crate) fn drain_pending_inputs(&self) -> Vec<InputKind> {
        self.wake_signaled.store(false, Ordering::Release);
        std::mem::take(&mut *self.pending_inputs.lock())
    }

    pub(crate) fn post_command(&self, hwnd: HWND, cmd: HwndCommand) {
        self.pending_commands.lock().push(cmd);
        if !self.cmd_posted.swap(true, Ordering::SeqCst) {
            let posted =
                unsafe { PostMessageW(Some(hwnd), WM_UI_CMD, WPARAM(0), LPARAM(0)).is_ok() };
            if !posted {
                self.cmd_posted.store(false, Ordering::SeqCst);
            }
        }
    }
}

fn try_coalesce_scroll_delta(dst: &mut ScrollDelta, add: ScrollDelta) -> bool {
    match (dst, add) {
        (ScrollDelta::Pixels(a), ScrollDelta::Pixels(b)) => {
            *a = LogicalPoint::new(px(a.x.0 + b.x.0), px(a.y.0 + b.y.0));
            true
        }
        (ScrollDelta::Lines { x: ax, y: ay }, ScrollDelta::Lines { x: bx, y: by }) => {
            *ax += bx;
            *ay += by;
            true
        }
        (ScrollDelta::Pages { x: ax, y: ay }, ScrollDelta::Pages { x: bx, y: by }) => {
            *ax += bx;
            *ay += by;
            true
        }
        _ => false,
    }
}

fn drain_inputs_from_bridge(
    bridge: &Win32SharedBridge,
    last_geom_gen: &mut u64,
    last_geom_scale: &mut ScaleFactor,
) -> Vec<InputKind> {
    bridge.wake_signaled.store(false, Ordering::Release);
    let mut out = std::mem::take(&mut *bridge.pending_inputs.lock());
    let geom = *bridge.geometry.lock();
    if geom.generation != *last_geom_gen {
        *last_geom_gen = geom.generation;
        if geom.scale != *last_geom_scale {
            *last_geom_scale = geom.scale;
            out.push(InputKind::WindowScaleChanged { scale: geom.scale });
        }
        out.push(InputKind::WindowResized {
            size: geom.size,
            scale: geom.scale,
        });
    }
    out
}

struct Win32WindowState {
    bridge: Arc<Win32SharedBridge>,
    borderless_chrome: bool,
    dark_mode: bool,
    min_size: Option<LogicalSize>,
    max_size: Option<LogicalSize>,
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
    ime_active: bool,
    ime_editor_id: Option<u64>,
    clock_boosted: bool,
    post_quit_on_destroy: bool,
    destroyed: bool,
    a11y: Option<Win32A11yAdapter>,
}

pub struct Win32Window {
    hwnd: HWND,
    state_ptr: *mut Win32WindowState,
    #[cfg(test)]
    bridge: Arc<Win32SharedBridge>,
    last_geom_gen: u64,
    last_geom_scale: ScaleFactor,
}

impl Win32Window {
    #[cfg(test)]
    pub fn create(config: &WindowConfig, dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        Self::create_standalone(config, dispatcher, true)
    }

    #[cfg(test)]
    pub fn create_hidden(
        config: &WindowConfig,
        dispatcher: Dispatcher,
    ) -> Result<Self, PlatformError> {
        Self::create_standalone(config, dispatcher, false)
    }

    #[cfg(test)]
    fn create_standalone(
        cfg: &WindowConfig,
        dispatcher: Dispatcher,
        show: bool,
    ) -> Result<Self, PlatformError> {
        let bridge = Arc::new(Win32SharedBridge::new(
            cfg.size,
            ScaleFactor::ONE,
            Arc::new(EventHandleSlot::empty()),
            Arc::new(EventHandleSlot::empty()),
        ));
        let (hinst, cls) = init_dpi_and_class(
            "KytrixWindowClass",
            WNDCLASS_STYLES::default(),
            Some(window_proc),
        );
        Self::create_with_class_and_bridge(cfg, dispatcher, bridge, show, false, hinst, &cls)
    }

    pub(crate) fn create_for_host(
        cfg: &WindowConfig,
        dispatcher: Dispatcher,
        bridge: Arc<Win32SharedBridge>,
        show: bool,
    ) -> Result<Self, PlatformError> {
        let (hinst, cls) = init_dpi_and_class(
            "KytrixWindowClass",
            WNDCLASS_STYLES::default(),
            Some(window_proc),
        );
        Self::create_with_class_and_bridge(cfg, dispatcher, bridge, show, true, hinst, &cls)
    }

    #[cfg(test)]
    pub(crate) fn create_with_class(
        cfg: &WindowConfig,
        dispatcher: Dispatcher,
        show: bool,
        hinst: HMODULE,
        cls: &[u16],
    ) -> Result<Self, PlatformError> {
        let bridge = Arc::new(Win32SharedBridge::new(
            cfg.size,
            ScaleFactor::ONE,
            Arc::new(EventHandleSlot::empty()),
            Arc::new(EventHandleSlot::empty()),
        ));
        Self::create_with_class_and_bridge(cfg, dispatcher, bridge, show, false, hinst, cls)
    }

    fn create_with_class_and_bridge(
        cfg: &WindowConfig,
        dispatcher: Dispatcher,
        bridge: Arc<Win32SharedBridge>,
        show: bool,
        post_quit_on_destroy: bool,
        hinst: HMODULE,
        cls: &[u16],
    ) -> Result<Self, PlatformError> {
        let (title_w, dark, (wheel_scroll_lines, wheel_scroll_chars)) = (
            to_wide(&cfg.title),
            is_system_dark_mode(),
            system_wheel_scroll_settings(),
        );
        let state_ptr = Box::into_raw(Box::new(Win32WindowState {
            bridge: Arc::clone(&bridge),
            borderless_chrome: cfg.borderless_chrome,
            dark_mode: cfg.dark_mode,
            min_size: cfg.min_size,
            max_size: cfg.max_size,
            size: cfg.size,
            scale: ScaleFactor::ONE,
            nc_size_delta: (0, 0),
            cursor: Cursor::Default,
            cursors: Win32CursorBank::default(),
            last_hittest: HTCLIENT,
            nc_max_pressed: false,
            nc_max_hovered: false,
            nc_mouse_tracked: false,
            mouse_inside: false,
            mouse_captured: false,
            pressed_buttons: 0,
            window_focused: false,
            high_surrogate: None,
            last_dark_mode: dark,
            wheel_scroll_lines,
            wheel_scroll_chars,
            ime_active: true,
            ime_editor_id: None,
            clock_boosted: false,
            post_quit_on_destroy,
            destroyed: false,
            a11y: None,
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
        let initial_chrome = ChromeLayout {
            titlebar_height: if cfg.borderless_chrome {
                (34.0 * dpr).round() as i32
            } else {
                0
            },
            resize_border: if cfg.resizable {
                (8.0 * dpr).round() as i32
            } else {
                0
            },
            maximize_button_rect: None,
            drag_rects: Vec::new(),
        };
        bridge.set_chrome_layout(initial_chrome);
        unsafe {
            let st = &mut *state_ptr;
            st.scale = scale;
            st.a11y = Some(Win32A11yAdapter::with_shared(
                hwnd,
                false,
                dispatcher,
                Arc::clone(&bridge.a11y_activated),
                Arc::clone(&bridge.a11y_actions),
            ));
        }
        if cfg.borderless_chrome {
            configure_borderless_frame(hwnd, cfg.dark_mode);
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
        }
        let client_size = client_logical_size(hwnd, cfg.size);
        let (maximized, minimized) = unsafe {
            (*state_ptr).size = client_size;
            (IsZoomed(hwnd).as_bool(), IsIconic(hwnd).as_bool())
        };
        bridge.update_refresh_rate(monitor_refresh_rate_hz(hwnd));
        let (last_geom_gen, last_geom_scale) =
            bridge.reset_after_create(client_size, scale, maximized, minimized);
        if show {
            show_window(hwnd, SW_SHOW);
        }
        Ok(Self {
            hwnd,
            state_ptr,
            #[cfg(test)]
            bridge,
            last_geom_gen,
            last_geom_scale,
        })
    }

    #[cfg(test)]
    pub fn scale_factor(&self) -> ScaleFactor {
        dpi_scale(self.hwnd)
    }

    #[cfg(test)]
    pub fn refresh_rate_hz(&self) -> f64 {
        monitor_refresh_rate_hz(self.hwnd)
    }

    #[cfg(test)]
    pub fn set_title(&self, title: &str) {
        let wide = to_wide(title);
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
    }

    #[cfg(test)]
    pub fn set_cursor(&mut self, cursor: Cursor) {
        let apply = unsafe {
            let st = &mut *self.state_ptr;
            (std::mem::replace(&mut st.cursor, cursor) != cursor && st.last_hittest == HTCLIENT)
                .then_some(st.scale)
        };
        if let Some(scale) = apply {
            apply_cursor_state(self.state_ptr, cursor, scale);
        }
    }

    #[cfg(test)]
    pub fn close(&mut self) {
        self.bridge.close_requested.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub fn set_dark_mode(&mut self, dark: bool) {
        unsafe {
            (*self.state_ptr).dark_mode = dark;
        }
        apply_immersive_dark_mode(self.hwnd, dark);
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    #[cfg(test)]
    pub fn minimize(&self) {
        show_window(self.hwnd, SW_MINIMIZE);
    }

    #[cfg(test)]
    pub fn toggle_maximize(&self) {
        toggle_zoom(self.hwnd);
    }

    #[cfg(test)]
    pub fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.hwnd).as_bool() }
    }

    #[cfg(test)]
    pub fn is_minimized(&self) -> bool {
        self.bridge.minimized.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn close_requested(&self) -> bool {
        self.bridge.close_requested.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        let dpr = self.scale_factor().value().max(1.0);
        let (mut active, mut editor_id) = unsafe {
            let st = &*self.state_ptr;
            (st.ime_active, st.ime_editor_id)
        };
        sync_ime_snapshot(self.hwnd, &mut active, &mut editor_id, snapshot, dpr);
        unsafe {
            let st = &mut *self.state_ptr;
            st.ime_active = active;
            st.ime_editor_id = editor_id;
        }
    }

    #[cfg(test)]
    pub fn sync_a11y(&mut self, window: &mut Window) {
        let mut a11y = unsafe { (*self.state_ptr).a11y.take() };
        a11y.as_mut().expect("a11y adapter").sync_window(window);
        unsafe {
            (*self.state_ptr).a11y = a11y;
        }
    }

    #[cfg(test)]
    pub fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        unsafe { (*self.state_ptr).a11y.as_mut().expect("a11y adapter") }.drain_actions()
    }

    #[cfg(test)]
    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.bridge.set_chrome_layout(chrome);
    }

    #[cfg(test)]
    pub fn drain_inputs(&mut self) -> Vec<InputKind> {
        drain_inputs_from_bridge(
            &self.bridge,
            &mut self.last_geom_gen,
            &mut self.last_geom_scale,
        )
    }
}

impl Drop for Win32Window {
    fn drop(&mut self) {
        unsafe {
            let destroyed = (*self.state_ptr).destroyed;
            if !destroyed {
                if std::mem::replace(&mut (*self.state_ptr).clock_boosted, false) {
                    set_compositor_clock_boost(false);
                }
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
            }
            drop(Box::from_raw(self.state_ptr));
            self.state_ptr = std::ptr::null_mut();
        }
    }
}

pub(crate) struct ComStaGuard {
    uninit: bool,
}

impl ComStaGuard {
    pub(crate) fn enter() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self::from_hresult(hr)
    }

    pub(crate) fn from_hresult(hr: windows::core::HRESULT) -> Self {
        Self {
            uninit: hr == S_OK || hr == S_FALSE,
        }
    }

    #[cfg(test)]
    pub(crate) const fn will_uninit(&self) -> bool {
        self.uninit
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct HwndInit {
    hwnd_raw: usize,
    thread_id: u32,
    geom_gen: u64,
    geom_scale: ScaleFactor,
}

pub(crate) struct Win32Host {
    hwnd: HWND,
    thread_id: u32,
    bridge: Arc<Win32SharedBridge>,
    hwnd_thread: Option<JoinHandle<()>>,
    event_loop: Win32EventLoop,
    clipboard: Win32Clipboard,
    last_geom_gen: u64,
    last_geom_scale: ScaleFactor,
    last_chrome: Arc<ChromeLayout>,
    last_cursor: Cursor,
    last_ime: Option<EditorImeSnapshot>,
    ime_synced: bool,
    last_vblank_wake: Option<Instant>,
}

impl Win32Host {
    pub(crate) fn create_with(
        config: &WindowConfig,
        show: bool,
        make_loop: &mut dyn FnMut(Dispatcher) -> Result<Win32EventLoop, PlatformError>,
        make_window: fn(
            &WindowConfig,
            Dispatcher,
            Arc<Win32SharedBridge>,
            bool,
        ) -> Result<Win32Window, PlatformError>,
    ) -> Result<Self, PlatformError> {
        let dispatcher = Dispatcher::new();
        let event_loop = make_loop(dispatcher.clone())?;
        let bridge = Arc::new(Win32SharedBridge::new(
            config.size,
            ScaleFactor::ONE,
            event_loop.wake_slot(),
            event_loop.close_slot(),
        ));
        let (tx, rx) = mpsc::sync_channel::<Result<HwndInit, PlatformError>>(1);
        let cfg_owned = config.clone();
        let bridge_thread = Arc::clone(&bridge);
        let hwnd_thread = thread::Builder::new()
            .name(String::from("kytrix-win32-hwnd"))
            .spawn(move || {
                let _com_sta = ComStaGuard::enter();
                let win =
                    match make_window(&cfg_owned, dispatcher, Arc::clone(&bridge_thread), show) {
                        Ok(win) => win,
                        Err(e) => {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    };
                let init = HwndInit {
                    hwnd_raw: win.hwnd().0 as usize,
                    thread_id: unsafe { GetCurrentThreadId() },
                    geom_gen: win.last_geom_gen,
                    geom_scale: win.last_geom_scale,
                };
                let _ = tx.send(Ok(init));
                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        let _ = DispatchMessageW(&msg);
                    }
                }
                bridge_thread.alive.store(false, Ordering::Release);
                bridge_thread.signal_close();
                bridge_thread.signal_wake();
                drop(win);
            })
            .expect("spawn win32 hwnd thread");

        let init = match rx.recv().expect("hwnd thread init channel") {
            Ok(init) => init,
            Err(e) => {
                let _ = hwnd_thread.join();
                bridge.detach_events();
                return Err(e);
            }
        };

        let hwnd = HWND(init.hwnd_raw as *mut _);
        let clipboard = Win32Clipboard::new(hwnd);
        let last_chrome = bridge.chrome.load_full();
        Ok(Self {
            hwnd,
            thread_id: init.thread_id,
            bridge,
            hwnd_thread: Some(hwnd_thread),
            event_loop,
            clipboard,
            last_geom_gen: init.geom_gen,
            last_geom_scale: init.geom_scale,
            last_chrome,
            last_cursor: Cursor::Default,
            last_ime: None,
            ime_synced: false,
            last_vblank_wake: None,
        })
    }

    pub(crate) fn create(config: &WindowConfig, show: bool) -> Result<Self, PlatformError> {
        Self::create_with(
            config,
            show,
            &mut Win32EventLoop::new,
            Win32Window::create_for_host,
        )
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub(crate) fn has_pending_geometry_change(&self) -> bool {
        self.bridge.geometry.lock().generation != self.last_geom_gen
    }
}

impl Drop for Win32Host {
    fn drop(&mut self) {
        self.bridge.signal_close();
        let handle = self.hwnd_thread.take().expect("hwnd thread");
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CANCELMODE, WPARAM(0), LPARAM(0));
            if PostMessageW(Some(self.hwnd), WM_UI_SHUTDOWN, WPARAM(0), LPARAM(0)).is_err() {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        let _ = handle.join();
        self.bridge.detach_events();
    }
}

impl PlatformHost for Win32Host {
    fn size(&self) -> LogicalSize {
        self.bridge.geometry.lock().size
    }
    fn scale_factor(&self) -> ScaleFactor {
        self.bridge.geometry.lock().scale
    }
    fn refresh_rate_hz(&self) -> f64 {
        self.bridge.refresh_rate_hz()
    }
    fn is_maximized(&self) -> bool {
        self.bridge.maximized.load(Ordering::Acquire)
    }
    fn is_minimized(&self) -> bool {
        self.bridge.minimized.load(Ordering::Acquire)
    }
    fn close_requested(&self) -> bool {
        self.bridge.close_requested.load(Ordering::Acquire)
    }
    fn uses_macos_chrome(&self) -> bool {
        false
    }
    fn dispatcher(&self) -> Dispatcher {
        self.event_loop.dispatcher().clone()
    }
    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        Box::new(Win32Clipboard::new(self.hwnd))
    }
    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.clipboard.set_text(text)
    }
    fn open_external_url(&mut self, url: &str) {
        open_external_url(url);
    }
    fn set_title(&mut self, title: &str) {
        self.bridge
            .post_command(self.hwnd, HwndCommand::SetTitle(title.to_owned()));
    }
    fn set_dark_mode(&mut self, dark: bool) {
        self.bridge
            .post_command(self.hwnd, HwndCommand::SetDarkMode(dark));
    }
    fn set_cursor(&mut self, cursor: Cursor) {
        if self.last_cursor != cursor {
            self.last_cursor = cursor;
            self.bridge
                .post_command(self.hwnd, HwndCommand::SetCursor(cursor));
        }
    }
    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        if *self.last_chrome != chrome {
            let next = Arc::new(chrome);
            self.bridge.chrome.store(Arc::clone(&next));
            self.last_chrome = next;
        }
    }
    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        if !self.ime_synced || self.last_ime.as_ref() != snapshot {
            self.ime_synced = true;
            let next = snapshot.cloned();
            self.last_ime = next.clone();
            self.bridge
                .post_command(self.hwnd, HwndCommand::SyncIme(next));
        }
    }
    fn sync_a11y(&mut self, window: &mut Window) {
        if !self.bridge.a11y_activated.load(Ordering::Acquire) {
            return;
        }
        if !window.is_a11y_active() {
            window.activate_a11y();
        }
        if let Some(update) = window.build_a11y_update() {
            self.bridge
                .post_command(self.hwnd, HwndCommand::PushA11yUpdate(update));
        }
    }
    fn drain_inputs(&mut self) -> Vec<InputKind> {
        drain_inputs_from_bridge(
            &self.bridge,
            &mut self.last_geom_gen,
            &mut self.last_geom_scale,
        )
    }
    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        std::mem::take(&mut *self.bridge.a11y_actions.lock())
    }
    fn pump(&mut self) -> bool {
        self.event_loop.drain_dispatcher();
        self.bridge.is_alive()
    }
    fn minimize(&mut self) {
        self.bridge.post_command(self.hwnd, HwndCommand::Minimize);
    }
    fn toggle_maximize(&mut self) {
        self.bridge
            .post_command(self.hwnd, HwndCommand::ToggleMaximize);
    }
    fn close(&mut self) {
        self.bridge.close_requested.store(true, Ordering::Release);
        self.bridge.signal_close();
        self.bridge.signal_wake();
    }
    fn is_in_modal_loop(&self) -> bool {
        self.bridge.is_in_modal_loop()
    }
    fn hold_before_input_sample(&mut self, ewma_frame_ms: f64) {
        let elapsed_ms = self
            .last_vblank_wake
            .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0);
        let hold_ms = compute_jit_sample_hold_ms(
            self.bridge.refresh_rate_hz(),
            ewma_frame_ms,
            elapsed_ms,
            self.is_in_modal_loop(),
            self.has_pending_geometry_change(),
        );
        self.event_loop.hold_high_res_ms(hold_ms);
    }
    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        if !active {
            self.bridge.wake_signaled.store(false, Ordering::SeqCst);
            self.event_loop.reset_wake();
            if self.bridge.has_pending_work(self.last_geom_gen)
                || self.event_loop.dispatcher().has_pending()
                || self.bridge.close_requested.load(Ordering::Acquire)
            {
                return;
            }
        }
        self.event_loop.wait_for_next_frame(active, timeout_ms);
        if active {
            self.last_vblank_wake = Some(Instant::now());
        }
    }
}

pub(crate) fn run_desktop_with<D: WindowDelegate>(
    config: WindowConfig,
    delegate: &mut D,
    make_host: &mut dyn FnMut(&WindowConfig) -> Result<Win32Host, PlatformError>,
    make_renderer: &mut dyn FnMut(
        HWND,
        LogicalSize,
        ScaleFactor,
    ) -> Result<D3d12Renderer, RenderError>,
) -> Result<(), EngineError> {
    let mut host = make_host(&config)?;
    let mut renderer = make_renderer(host.hwnd(), host.size(), host.scale_factor())?;
    let res = DesktopApp::run_with_host(&mut host, &mut renderer, &config, delegate);
    drop(renderer);
    drop(host);
    res
}

pub(crate) fn run_desktop<D: WindowDelegate>(
    config: WindowConfig,
    delegate: &mut D,
) -> Result<(), EngineError> {
    run_desktop_with(
        config,
        delegate,
        &mut |cfg| Win32Host::create(cfg, true),
        &mut |hwnd, size, scale| {
            D3d12Renderer::new_for_win32_window(hwnd, size, scale, BackendMode::Auto)
        },
    )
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

pub(crate) fn client_logical_size_with_scale(
    hwnd: HWND,
    scale: ScaleFactor,
    fallback: LogicalSize,
) -> LogicalSize {
    let mut rc = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
        let dpr = scale.value().max(1.0);
        LogicalSize::new(
            px((rc.right - rc.left).max(1) as f32 / dpr),
            px((rc.bottom - rc.top).max(1) as f32 / dpr),
        )
    } else {
        fallback
    }
}

pub(crate) fn client_logical_size(hwnd: HWND, fallback: LogicalSize) -> LogicalSize {
    client_logical_size_with_scale(hwnd, dpi_scale(hwnd), fallback)
}

pub(crate) fn resolve_monitor_refresh_rate(has_info: bool, sz_device: &[u16]) -> f64 {
    if has_info {
        display_refresh_rate_hz(PCWSTR(sz_device.as_ptr()), 24)
    } else {
        display_refresh_rate_hz(PCWSTR::null(), 24)
    }
}

pub(crate) fn monitor_refresh_rate_hz(hwnd: HWND) -> f64 {
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let has_info = unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo) }.as_bool();
    resolve_monitor_refresh_rate(has_info, &mi.szDevice)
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

pub(crate) fn query_spi_u32(action: SYSTEM_PARAMETERS_INFO_ACTION, fallback: u32) -> u32 {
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

fn apply_cursor_state(ptr: *mut Win32WindowState, cursor: Cursor, scale: ScaleFactor) {
    let handle = unsafe { (*ptr).cursors.resolve(cursor, scale) };
    unsafe {
        SetCursor(Some(handle));
    }
    unsafe {
        (*ptr).cursors.drain_retired();
    }
}

fn is_state_destroyed(hwnd: HWND, ptr: *mut Win32WindowState) -> bool {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Win32WindowState != ptr }
}

fn execute_hwnd_command(hwnd: HWND, ptr: *mut Win32WindowState, cmd: HwndCommand) {
    match cmd {
        HwndCommand::SetTitle(title) => {
            let wide = to_wide(&title);
            unsafe {
                let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
            }
        }
        HwndCommand::SetDarkMode(dark) => {
            unsafe {
                (*ptr).dark_mode = dark;
            }
            apply_immersive_dark_mode(hwnd, dark);
        }
        HwndCommand::SetCursor(cursor) => {
            let apply = unsafe {
                let st = &mut *ptr;
                (std::mem::replace(&mut st.cursor, cursor) != cursor && st.last_hittest == HTCLIENT)
                    .then_some(st.scale)
            };
            if let Some(scale) = apply {
                apply_cursor_state(ptr, cursor, scale);
            }
        }
        HwndCommand::SyncIme(snapshot) => {
            let (mut active, mut editor_id, dpr) = unsafe {
                let st = &*ptr;
                (st.ime_active, st.ime_editor_id, st.scale.value().max(1.0))
            };
            sync_ime_snapshot(hwnd, &mut active, &mut editor_id, snapshot.as_ref(), dpr);
            unsafe {
                let st = &mut *ptr;
                st.ime_active = active;
                st.ime_editor_id = editor_id;
            }
        }
        HwndCommand::PushA11yUpdate(update) => {
            let mut a11y = unsafe { (*ptr).a11y.take() };
            let events = a11y.as_mut().and_then(|a| a.prepare_update(update));
            unsafe {
                (*ptr).a11y = a11y;
            }
            if let Some(ev) = events {
                ev.raise();
            }
        }
        HwndCommand::Minimize => {
            show_window(hwnd, SW_MINIMIZE);
        }
        HwndCommand::ToggleMaximize => {
            toggle_zoom(hwnd);
        }
    }
}

pub(crate) unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let def = || unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    if msg == WM_NCCREATE {
        if lp.0 == 0 {
            return LRESULT(0);
        }
        let cs = unsafe { &*(lp.0 as *const CREATESTRUCTW) };
        if !cs.lpCreateParams.is_null() {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        }
        return def();
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Win32WindowState };
    if msg == WM_NCDESTROY {
        if !ptr.is_null() {
            let (bridge, post_quit, was_boosted) = unsafe {
                let s = &mut *ptr;
                s.destroyed = true;
                let boosted = std::mem::replace(&mut s.clock_boosted, false);
                (Arc::clone(&s.bridge), s.post_quit_on_destroy, boosted)
            };
            if was_boosted {
                set_compositor_clock_boost(false);
            }
            bridge.modal_depth.store(0, Ordering::Release);
            bridge.alive.store(false, Ordering::Release);
            bridge.close_requested.store(true, Ordering::Release);
            bridge.signal_close();
            bridge.signal_wake();
            if post_quit {
                unsafe { PostQuitMessage(0) };
            }
        }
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
    let push = |ev| st!(s => s.bridge.push_input(ev));
    match msg {
        WM_GETOBJECT => {
            let mut a11y = st!(s => s.a11y.take());
            let res = a11y.as_mut().and_then(|a| a.handle_wm_getobject(wp, lp));
            st!(s => s.a11y = a11y);
            if let Some(res) = res {
                return res;
            }
            return def();
        }
        WM_ERASEBKGND => {
            let dark_mode = st!(s => s.dark_mode);
            if wp.0 != 0 {
                let hdc = HDC(wp.0 as *mut c_void);
                let mut rc = RECT::default();
                let _ = unsafe { GetClientRect(hwnd, &mut rc) };
                unsafe {
                    let _ = FillRect(hdc, &rc, canvas_brush(dark_mode));
                }
            }
            return LRESULT(1);
        }
        WM_NCCALCSIZE if borderless => return handle_nccalcsize(hwnd, wp, lp),
        WM_NCHITTEST if borderless => {
            let chrome = st!(s => s.bridge.chrome.load_full());
            let hit = handle_nchittest(hwnd, lp, &chrome);
            st!(s => s.last_hittest = hit.0 as u32);
            return hit;
        }
        WM_NCMOUSEMOVE if borderless => {
            let need_track = if wp.0 as u32 == HTMAXBUTTON {
                let (x, y) = lparam_xy(lp);
                let mut pt = POINT { x, y };
                let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
                let modifiers = current_modifiers();
                st!(s => {
                    let dpr = s.scale.value().max(1.0);
                    let position =
                        LogicalPoint::new(px(pt.x as f32 / dpr), px(pt.y as f32 / dpr));
                    let was_any = s.mouse_inside || s.nc_max_hovered;
                    s.nc_max_hovered = true;
                    if !was_any {
                        s.bridge.push_input(InputKind::PointerEnter {
                            position,
                            modifiers,
                        });
                    }
                    s.bridge.push_input(InputKind::PointerMove {
                        position,
                        modifiers,
                    });
                    !std::mem::replace(&mut s.nc_mouse_tracked, true)
                })
            } else {
                st!(s => {
                    s.nc_max_pressed = false;
                    if std::mem::take(&mut s.nc_max_hovered) && !s.mouse_inside {
                        s.bridge.push_input(InputKind::PointerLeave);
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
            let (x, y) = lparam_xy(lp);
            let mut pt = POINT { x, y };
            let _ = unsafe { ScreenToClient(hwnd, &mut pt) };
            let modifiers = current_modifiers();
            let toggle = st!(s => {
                let dpr = s.scale.value().max(1.0);
                let position = LogicalPoint::new(px(pt.x as f32 / dpr), px(pt.y as f32 / dpr));
                if msg == WM_NCLBUTTONDOWN {
                    s.nc_max_pressed = true;
                    s.bridge.push_input(InputKind::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        modifiers,
                    });
                    false
                } else {
                    s.bridge.push_input(InputKind::PointerUp {
                        position,
                        button: PointerButton::Primary,
                        modifiers,
                    });
                    std::mem::take(&mut s.nc_max_pressed)
                }
            });
            if toggle {
                toggle_zoom(hwnd);
            }
        }
        WM_NCMOUSELEAVE => {
            st!(s => {
                s.nc_max_pressed = false;
                s.nc_mouse_tracked = false;
                if std::mem::take(&mut s.nc_max_hovered) && !s.mouse_inside {
                    s.bridge.push_input(InputKind::PointerLeave);
                }
            });
            return def();
        }
        WM_CAPTURECHANGED => {
            st!(s => {
                (s.nc_max_pressed, s.pressed_buttons) = (false, 0);
                if std::mem::take(&mut s.mouse_captured) {
                    s.bridge.push_input(InputKind::PointerCancel);
                }
            });
            return def();
        }
        WM_ENTERSIZEMOVE | WM_ENTERMENULOOP => {
            let boost = st!(s => {
                s.bridge.enter_modal_loop();
                if !s.clock_boosted {
                    s.clock_boosted = true;
                    true
                } else {
                    false
                }
            });
            if boost {
                set_compositor_clock_boost(true);
            }
            return def();
        }
        WM_EXITSIZEMOVE | WM_EXITMENULOOP => {
            let unboost = st!(s => {
                s.bridge.exit_modal_loop();
                if !s.bridge.is_in_modal_loop() && s.clock_boosted {
                    s.clock_boosted = false;
                    true
                } else {
                    false
                }
            });
            if unboost {
                set_compositor_clock_boost(false);
            }
            return def();
        }
        WM_WINDOWPOSCHANGED => {
            let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
            let iconic = unsafe { IsIconic(hwnd).as_bool() };
            let bridge = st!(s => Arc::clone(&s.bridge));
            bridge.maximized.store(zoomed, Ordering::Release);
            bridge.minimized.store(iconic, Ordering::Release);
            bridge.update_refresh_rate(monitor_refresh_rate_hz(hwnd));
            return def();
        }
        WM_DISPLAYCHANGE => {
            let bridge = st!(s => Arc::clone(&s.bridge));
            bridge.update_refresh_rate(monitor_refresh_rate_hz(hwnd));
            return def();
        }
        WM_GETMINMAXINFO => {
            if lp.0 == 0 {
                return LRESULT(0);
            }
            let (dpr, min_sz, max_sz, (nc_w, nc_h)) =
                st!(s => (s.scale.value().max(1.0), s.min_size, s.max_size, s.nc_size_delta));
            let pt = |s: LogicalSize| POINT {
                x: (s.width.0 * dpr).round() as i32 + nc_w,
                y: (s.height.0 * dpr).round() as i32 + nc_h,
            };
            let mmi = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
            if let Some(s) = min_sz {
                mmi.ptMinTrackSize = pt(s);
            }
            if let Some(s) = max_sz {
                mmi.ptMaxTrackSize = pt(s);
            }
        }
        WM_SETCURSOR => {
            let ht = (lp.0 & 0xFFFF) as u32;
            let apply = st!(s => {
                s.last_hittest = ht;
                (ht == HTCLIENT).then_some((s.cursor, s.scale))
            });
            if let Some((cursor, scale)) = apply {
                apply_cursor_state(ptr, cursor, scale);
                return LRESULT(1);
            }
            return def();
        }
        WM_DPICHANGED => {
            let dpi = (wp.0 & 0xFFFF) as u32;
            let bridge = st!(s => Arc::clone(&s.bridge));
            let scale = if dpi > 0 {
                ScaleFactor::new(dpi as f32 / 96.0)
            } else {
                st!(s => s.scale)
            };
            let need_cursor = if dpi > 0 {
                st!(s => {
                    s.scale = scale;
                    (s.last_hittest == HTCLIENT
                        && matches!(s.cursor, Cursor::Grab | Cursor::Grabbing | Cursor::RowResize))
                    .then_some(s.cursor)
                })
            } else {
                None
            };
            if let Some(cursor) = need_cursor {
                apply_cursor_state(ptr, cursor, scale);
            }
            if lp.0 != 0 {
                let r = unsafe { *(lp.0 as *const RECT) };
                unsafe {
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
            let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
            bridge.maximized.store(zoomed, Ordering::Release);
            if !zoomed {
                let nc_delta = measure_nc_size_delta(hwnd);
                st!(s => s.nc_size_delta = nc_delta);
            }
            let fallback = st!(s => s.size);
            let actual_size = client_logical_size_with_scale(hwnd, scale, fallback);
            st!(s => s.size = actual_size);
            bridge.update_geometry(actual_size, scale);
            bridge.update_refresh_rate(monitor_refresh_rate_hz(hwnd));
        }
        WM_SIZE => {
            let (w_px, h_px) = ((lp.0 & 0xFFFF) as u32, ((lp.0 >> 16) & 0xFFFF) as u32);
            let kind = wp.0 as u32;
            let bridge = st!(s => Arc::clone(&s.bridge));
            if kind == SIZE_MINIMIZED || w_px == 0 || h_px == 0 {
                bridge.minimized.store(true, Ordering::Release);
                bridge.signal_wake();
                return LRESULT(0);
            }
            let zoomed = kind == SIZE_MAXIMIZED || unsafe { IsZoomed(hwnd).as_bool() };
            bridge.maximized.store(zoomed, Ordering::Release);
            let was_minimized = bridge.minimized.swap(false, Ordering::AcqRel);
            let (size, scale) = st!(s => {
                let dpr = s.scale.value().max(1.0);
                s.size = LogicalSize::new(px(w_px as f32 / dpr), px(h_px as f32 / dpr));
                (s.size, s.scale)
            });
            bridge.update_geometry(size, scale);
            if was_minimized {
                bridge.signal_wake();
            }
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let focused = msg == WM_SETFOCUS;
            let mut a11y = st!(s => {
                s.window_focused = focused;
                if !focused {
                    s.nc_max_pressed = false;
                    s.nc_max_hovered = false;
                }
                s.bridge.push_input(InputKind::WindowFocusChanged { focused });
                s.a11y.take()
            });
            let a11y_events = a11y
                .as_mut()
                .and_then(|a| a.update_window_focus_events(focused));
            st!(s => s.a11y = a11y);
            if !focused {
                cancel_ime(hwnd);
            }
            let _ = a11y_events.map(accesskit_windows::QueuedEvents::raise);
        }
        WM_SETTINGCHANGE => {
            let dark = is_system_dark_mode();
            let (wheel_lines, wheel_chars) = system_wheel_scroll_settings();
            st!(s => {
                s.wheel_scroll_lines = wheel_lines;
                s.wheel_scroll_chars = wheel_chars;
                if dark != s.last_dark_mode {
                    s.last_dark_mode = dark;
                    s.bridge.push_input(InputKind::AppearanceChanged(if dark {
                        Appearance::Dark
                    } else {
                        Appearance::Light
                    }));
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
                    s.bridge.push_input(InputKind::PointerEnter { position, modifiers });
                }
                s.bridge.push_input(InputKind::PointerMove { position, modifiers });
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
                    s.bridge.push_input(InputKind::PointerLeave);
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
                    s.bridge.push_input(InputKind::PointerDown { position, button, modifiers });
                    !std::mem::replace(&mut s.mouse_captured, true)
                } else {
                    s.pressed_buttons &= !mask;
                    s.bridge.push_input(InputKind::PointerUp { position, button, modifiers });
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
                s.bridge.push_input(InputKind::Scroll {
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
            if matches!(msg, WM_SYSKEYDOWN | WM_SYSKEYUP) {
                return def();
            }
        }
        WM_CHAR => {
            let (unit, modifiers) = ((wp.0 & 0xFFFF) as u16, current_modifiers());
            st!(s => {
                let ch = decode_utf16_unit(&mut s.high_surrogate, unit);
                if let Some(c) = ch && !c.is_control() && !modifiers.primary_command() && !modifiers.contains(Modifiers::ALT) {
                    let mut buf = [0u8; 4];
                    s.bridge.push_input(InputKind::Key {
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
            st!(s => s.bridge.extend_inputs(evs.into_iter().map(InputKind::Ime).collect()));
        }
        WM_IME_ENDCOMPOSITION => push(InputKind::Ime(ImeEvent::Cancel)),
        WM_CLOSE => {
            let bridge = st!(s => Arc::clone(&s.bridge));
            bridge.close_requested.store(true, Ordering::Release);
            bridge.push_input(InputKind::CloseRequested);
            bridge.signal_close();
        }
        WM_UI_CMD => {
            let bridge = st!(s => Arc::clone(&s.bridge));
            'cmd_loop: loop {
                bridge.cmd_posted.store(false, Ordering::SeqCst);
                let cmds = std::mem::take(&mut *bridge.pending_commands.lock());
                if cmds.is_empty() {
                    break;
                }
                for cmd in cmds {
                    if is_state_destroyed(hwnd, ptr) {
                        break 'cmd_loop;
                    }
                    execute_hwnd_command(hwnd, ptr, cmd);
                }
            }
        }
        WM_UI_SHUTDOWN => unsafe {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            let _ = DestroyWindow(hwnd);
        },
        _ => return def(),
    }
    LRESULT(0)
}

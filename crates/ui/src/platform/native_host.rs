use std::cell::RefCell;

use accesskit::{ActionRequest, TreeUpdate};
use parking_lot::Mutex;
use platform_clipboard::api::{Clipboard as PlatformClipboard, MemoryClipboard};
#[cfg(target_os = "linux")]
use platform_clipboard::linux::WaylandClipboard;
#[cfg(target_os = "macos")]
use platform_clipboard::macos::MacOsClipboard;
#[cfg(target_os = "windows")]
use platform_clipboard::windows::Win32Clipboard;
use platform_desktop_window::types::{A11ySyncCallbacks, WindowConfig as PlatformWindowConfig};
#[cfg(target_os = "linux")]
use platform_desktop_window::{linux::window::WaylandHost, types::WaylandSurfaceHandle};
#[cfg(target_os = "macos")]
use platform_desktop_window::{
    macos::window::{MacOsHost, MacOsWindowHost},
    types::MacOsSurfaceHandle,
};
#[cfg(target_os = "windows")]
use platform_desktop_window::{types::Win32SurfaceHandle, windows::window::Win32Host};

use crate::{
    app::Window,
    error::{EngineError, PlatformError},
    event::{EditorImeSnapshot, InputKind},
    math::{LogicalSize, ScaleFactor},
    platform::{
        convert::{
            cursor_to_platform, ime_snapshot_to_platform, scale_from_platform, size_from_platform,
            window_event_to_input,
        },
        cursor_assets::cursor_rasterizer,
        host::open_external_url,
        types::{ChromeLayout, Clipboard, PlatformHost},
    },
    runtime::types::Dispatcher,
    style::Cursor,
};

static MEMORY_CLIPBOARD_OVERRIDE: Mutex<Option<MemoryClipboard>> = Mutex::new(None);

pub(crate) fn replace_memory_clipboard_override(
    next: Option<MemoryClipboard>,
) -> Option<MemoryClipboard> {
    std::mem::replace(&mut *MEMORY_CLIPBOARD_OVERRIDE.lock(), next)
}

pub(crate) struct ClipboardBridge<C>(pub C);

impl<C: PlatformClipboard> Clipboard for ClipboardBridge<C> {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        self.0.get_text().map_err(PlatformError::from)
    }

    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.0.set_text(text).map_err(PlatformError::from)
    }
}

pub(crate) fn build_a11y_sync<F>(window: &mut Window, f: F)
where
    F: FnOnce(A11ySyncCallbacks<'_>),
{
    let win_cell = RefCell::new(window);
    let mut is_active = || win_cell.borrow().is_a11y_active();
    let mut activate = || win_cell.borrow_mut().activate_a11y();
    let mut deactivate = || win_cell.borrow_mut().deactivate_a11y();
    let mut build_update = || -> Option<TreeUpdate> { win_cell.borrow_mut().build_a11y_update() };
    f(A11ySyncCallbacks {
        is_active: &mut is_active,
        activate: &mut activate,
        deactivate: &mut deactivate,
        build_update: &mut build_update,
    });
}

fn override_clipboard() -> Option<Box<dyn Clipboard>> {
    MEMORY_CLIPBOARD_OVERRIDE
        .lock()
        .as_ref()
        .cloned()
        .map(|mem| Box::new(ClipboardBridge(mem)) as Box<dyn Clipboard>)
}

#[cfg(target_os = "windows")]
pub(crate) struct Win32HostBridge {
    inner: Win32Host,
}

#[cfg(target_os = "windows")]
impl Win32HostBridge {
    pub(crate) fn connect(
        config: &PlatformWindowConfig,
        show: bool,
    ) -> Result<Self, PlatformError> {
        Win32Host::create_with_rasterizer(config, show, Some(cursor_rasterizer()))
            .map(|inner| Self { inner })
            .map_err(PlatformError::from)
    }

    pub(crate) fn surface_handle(&self) -> Win32SurfaceHandle {
        self.inner.surface_handle()
    }
}

#[cfg(target_os = "windows")]
impl PlatformHost for Win32HostBridge {
    fn size(&self) -> LogicalSize {
        size_from_platform(self.inner.size())
    }

    fn scale_factor(&self) -> ScaleFactor {
        scale_from_platform(self.inner.scale_factor())
    }

    fn refresh_rate_hz(&self) -> f64 {
        self.inner.refresh_rate_hz()
    }

    fn is_maximized(&self) -> bool {
        self.inner.is_maximized()
    }

    fn is_minimized(&self) -> bool {
        self.inner.is_minimized()
    }

    fn close_requested(&self) -> bool {
        self.inner.close_requested()
    }

    fn uses_macos_chrome(&self) -> bool {
        self.inner.uses_macos_chrome()
    }

    fn macos_traffic_light_inset(&self) -> f32 {
        self.inner.macos_traffic_light_inset()
    }

    fn dispatcher(&self) -> Dispatcher {
        self.inner.dispatcher()
    }

    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        override_clipboard().unwrap_or_else(|| {
            Box::new(ClipboardBridge(Win32Clipboard::new(
                self.inner.surface_handle().hwnd,
            )))
        })
    }

    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.take_clipboard().set_text(text)
    }

    fn open_external_url(&mut self, url: &str) {
        open_external_url(url);
    }

    fn set_title(&mut self, title: &str) {
        self.inner.set_title(title);
    }

    fn set_dark_mode(&mut self, dark: bool) {
        self.inner.set_dark_mode(dark);
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.inner.set_cursor(cursor_to_platform(cursor));
    }

    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.inner.set_chrome_layout(chrome);
    }

    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        let mapped = snapshot.map(ime_snapshot_to_platform);
        self.inner.sync_ime_state(mapped.as_ref());
    }

    fn sync_a11y(&mut self, window: &mut Window) {
        build_a11y_sync(window, |cbs| self.inner.sync_a11y(cbs));
    }

    fn drain_inputs(&mut self) -> Vec<InputKind> {
        self.inner
            .drain_inputs()
            .into_iter()
            .map(window_event_to_input)
            .collect()
    }

    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.inner.drain_a11y_actions()
    }

    fn pump(&mut self) -> bool {
        self.inner.pump()
    }

    fn pump_with_modal_step(
        &mut self,
        on_modal_step: &mut dyn FnMut(&mut dyn PlatformHost) -> Result<(), EngineError>,
    ) -> Result<bool, EngineError> {
        let _ = on_modal_step;
        Ok(self.pump())
    }

    fn minimize(&mut self) {
        self.inner.minimize();
    }

    fn toggle_maximize(&mut self) {
        self.inner.toggle_maximize();
    }

    fn close(&mut self) {
        self.inner.close();
    }

    fn is_in_modal_loop(&self) -> bool {
        self.inner.is_in_modal_loop()
    }

    fn pending_geometry(&self) -> Option<(LogicalSize, ScaleFactor)> {
        self.inner
            .pending_geometry()
            .map(|(sz, sc)| (size_from_platform(sz), scale_from_platform(sc)))
    }

    fn hold_before_input_sample(&mut self, ewma_frame_ms: f64, will_reconfigure_resize: bool) {
        self.inner
            .hold_before_input_sample(ewma_frame_ms, will_reconfigure_resize);
    }

    fn reveal_after_first_present(&mut self) {
        self.inner.reveal_after_first_present();
    }

    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        self.inner.wait_for_next_frame(active, timeout_ms);
    }
}

#[cfg(target_os = "macos")]
pub(crate) struct MacOsHostBridge {
    inner: RefCell<MacOsHost>,
}

#[cfg(target_os = "macos")]
impl MacOsHostBridge {
    pub(crate) fn connect(config: &PlatformWindowConfig) -> Result<Self, PlatformError> {
        MacOsHost::create_with_rasterizer(config, Some(cursor_rasterizer()))
            .map(|inner| Self {
                inner: RefCell::new(inner),
            })
            .map_err(PlatformError::from)
    }

    pub(crate) fn surface_handle(&self) -> MacOsSurfaceHandle {
        self.inner.borrow().surface_handle()
    }

    fn with_modal<R>(&self, f: impl FnOnce(&MacOsModalBridge<'_>) -> R) -> R {
        let mut host = self.inner.borrow_mut();
        let modal = MacOsModalBridge {
            inner: host.window_host_mut(),
        };
        f(&modal)
    }

    fn modal_bridge(&mut self) -> MacOsModalBridge<'_> {
        MacOsModalBridge {
            inner: self.inner.get_mut().window_host_mut(),
        }
    }
}

#[cfg(target_os = "macos")]
struct MacOsModalBridge<'a> {
    inner: &'a mut MacOsWindowHost,
}

#[cfg(target_os = "macos")]
impl PlatformHost for MacOsModalBridge<'_> {
    fn size(&self) -> LogicalSize {
        size_from_platform(self.inner.size())
    }

    fn scale_factor(&self) -> ScaleFactor {
        scale_from_platform(self.inner.scale_factor())
    }

    fn refresh_rate_hz(&self) -> f64 {
        self.inner.refresh_rate_hz()
    }

    fn is_maximized(&self) -> bool {
        self.inner.is_maximized()
    }

    fn is_minimized(&self) -> bool {
        self.inner.is_minimized()
    }

    fn close_requested(&self) -> bool {
        self.inner.close_requested()
    }

    fn uses_macos_chrome(&self) -> bool {
        self.inner.uses_macos_chrome()
    }

    fn macos_traffic_light_inset(&self) -> f32 {
        self.inner.macos_traffic_light_inset()
    }

    fn dispatcher(&self) -> Dispatcher {
        self.inner.dispatcher()
    }

    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        override_clipboard().unwrap_or_else(|| Box::new(ClipboardBridge(MacOsClipboard::new())))
    }

    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.take_clipboard().set_text(text)
    }

    fn open_external_url(&mut self, url: &str) {
        open_external_url(url);
    }

    fn set_title(&mut self, title: &str) {
        self.inner.set_title(title);
    }

    fn set_dark_mode(&mut self, dark: bool) {
        self.inner.set_dark_mode(dark);
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.inner.set_cursor(cursor_to_platform(cursor));
    }

    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.inner.set_chrome_layout(chrome);
    }

    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        let mapped = snapshot.map(ime_snapshot_to_platform);
        self.inner.sync_ime_state(mapped.as_ref());
    }

    fn sync_a11y(&mut self, window: &mut Window) {
        build_a11y_sync(window, |cbs| self.inner.sync_a11y(cbs));
    }

    fn drain_inputs(&mut self) -> Vec<InputKind> {
        self.inner
            .drain_inputs()
            .into_iter()
            .map(window_event_to_input)
            .collect()
    }

    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.inner.drain_a11y_actions()
    }

    fn pump(&mut self) -> bool {
        self.inner.pump()
    }

    fn minimize(&mut self) {
        self.inner.minimize();
    }

    fn toggle_maximize(&mut self) {
        self.inner.toggle_maximize();
    }

    fn close(&mut self) {
        self.inner.close();
    }

    fn is_in_modal_loop(&self) -> bool {
        self.inner.is_in_modal_loop()
    }

    fn pending_geometry(&self) -> Option<(LogicalSize, ScaleFactor)> {
        self.inner
            .pending_geometry()
            .map(|(sz, sc)| (size_from_platform(sz), scale_from_platform(sc)))
    }

    fn hold_before_input_sample(&mut self, ewma_frame_ms: f64, will_reconfigure_resize: bool) {
        self.inner
            .hold_before_input_sample(ewma_frame_ms, will_reconfigure_resize);
    }

    fn reveal_after_first_present(&mut self) {
        self.inner.reveal_after_first_present();
    }

    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        self.inner.wait_for_next_frame(active, timeout_ms);
    }
}

#[cfg(target_os = "macos")]
impl PlatformHost for MacOsHostBridge {
    fn size(&self) -> LogicalSize {
        self.with_modal(|m| m.size())
    }

    fn scale_factor(&self) -> ScaleFactor {
        self.with_modal(|m| m.scale_factor())
    }

    fn refresh_rate_hz(&self) -> f64 {
        self.with_modal(|m| m.refresh_rate_hz())
    }

    fn is_maximized(&self) -> bool {
        self.with_modal(|m| m.is_maximized())
    }

    fn is_minimized(&self) -> bool {
        self.with_modal(|m| m.is_minimized())
    }

    fn close_requested(&self) -> bool {
        self.with_modal(|m| m.close_requested())
    }

    fn uses_macos_chrome(&self) -> bool {
        self.with_modal(|m| m.uses_macos_chrome())
    }

    fn macos_traffic_light_inset(&self) -> f32 {
        self.with_modal(|m| m.macos_traffic_light_inset())
    }

    fn dispatcher(&self) -> Dispatcher {
        self.with_modal(|m| m.dispatcher())
    }

    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        self.modal_bridge().take_clipboard()
    }

    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.modal_bridge().set_clipboard_text(text)
    }

    fn open_external_url(&mut self, url: &str) {
        self.modal_bridge().open_external_url(url);
    }

    fn set_title(&mut self, title: &str) {
        self.modal_bridge().set_title(title);
    }

    fn set_dark_mode(&mut self, dark: bool) {
        self.modal_bridge().set_dark_mode(dark);
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.modal_bridge().set_cursor(cursor);
    }

    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.modal_bridge().set_chrome_layout(chrome);
    }

    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        self.modal_bridge().sync_ime_state(snapshot);
    }

    fn sync_a11y(&mut self, window: &mut Window) {
        self.modal_bridge().sync_a11y(window);
    }

    fn drain_inputs(&mut self) -> Vec<InputKind> {
        self.modal_bridge().drain_inputs()
    }

    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.modal_bridge().drain_a11y_actions()
    }

    fn pump(&mut self) -> bool {
        self.inner.get_mut().pump()
    }

    fn pump_with_modal_step(
        &mut self,
        on_modal_step: &mut dyn FnMut(&mut dyn PlatformHost) -> Result<(), EngineError>,
    ) -> Result<bool, EngineError> {
        self.inner
            .get_mut()
            .pump_with_modal_step(&mut |modal_host| {
                let mut bridge = MacOsModalBridge { inner: modal_host };
                on_modal_step(&mut bridge)
            })
    }

    fn minimize(&mut self) {
        self.modal_bridge().minimize();
    }

    fn toggle_maximize(&mut self) {
        self.modal_bridge().toggle_maximize();
    }

    fn close(&mut self) {
        self.modal_bridge().close();
    }

    fn is_in_modal_loop(&self) -> bool {
        self.with_modal(|m| m.is_in_modal_loop())
    }

    fn pending_geometry(&self) -> Option<(LogicalSize, ScaleFactor)> {
        self.with_modal(|m| m.pending_geometry())
    }

    fn hold_before_input_sample(&mut self, ewma_frame_ms: f64, will_reconfigure_resize: bool) {
        self.modal_bridge()
            .hold_before_input_sample(ewma_frame_ms, will_reconfigure_resize);
    }

    fn reveal_after_first_present(&mut self) {
        self.modal_bridge().reveal_after_first_present();
    }

    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        self.inner.get_mut().wait_for_next_frame(active, timeout_ms);
    }
}

#[cfg(target_os = "linux")]
pub(crate) struct WaylandHostBridge {
    inner: WaylandHost,
    clipboard: WaylandClipboard,
}

#[cfg(target_os = "linux")]
impl WaylandHostBridge {
    pub(crate) fn connect(config: &PlatformWindowConfig) -> Result<Self, PlatformError> {
        WaylandHost::connect(config)
            .map(|inner| Self {
                inner,
                clipboard: WaylandClipboard::new(),
            })
            .map_err(PlatformError::from)
    }

    pub(crate) fn surface_handle(&self) -> Result<WaylandSurfaceHandle, PlatformError> {
        self.inner.surface_handle().map_err(PlatformError::from)
    }
}

#[cfg(target_os = "linux")]
impl PlatformHost for WaylandHostBridge {
    fn size(&self) -> LogicalSize {
        size_from_platform(self.inner.size())
    }

    fn scale_factor(&self) -> ScaleFactor {
        scale_from_platform(self.inner.scale_factor())
    }

    fn refresh_rate_hz(&self) -> f64 {
        self.inner.refresh_rate_hz()
    }

    fn is_maximized(&self) -> bool {
        self.inner.is_maximized()
    }

    fn is_minimized(&self) -> bool {
        self.inner.is_minimized()
    }

    fn close_requested(&self) -> bool {
        self.inner.close_requested()
    }

    fn uses_macos_chrome(&self) -> bool {
        self.inner.uses_macos_chrome()
    }

    fn macos_traffic_light_inset(&self) -> f32 {
        self.inner.macos_traffic_light_inset()
    }

    fn dispatcher(&self) -> Dispatcher {
        self.inner.dispatcher()
    }

    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        override_clipboard().unwrap_or_else(|| Box::new(ClipboardBridge(self.clipboard.clone())))
    }

    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.take_clipboard().set_text(text)
    }

    fn open_external_url(&mut self, url: &str) {
        open_external_url(url);
    }

    fn set_title(&mut self, title: &str) {
        self.inner.set_title(title);
    }

    fn set_dark_mode(&mut self, dark: bool) {
        self.inner.set_dark_mode(dark);
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.inner.set_cursor(cursor_to_platform(cursor));
    }

    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.inner.set_chrome_layout(chrome);
    }

    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        let mapped = snapshot.map(ime_snapshot_to_platform);
        self.inner.sync_ime_state(mapped.as_ref());
    }

    fn sync_a11y(&mut self, window: &mut Window) {
        build_a11y_sync(window, |cbs| self.inner.sync_a11y(cbs));
    }

    fn drain_inputs(&mut self) -> Vec<InputKind> {
        self.inner
            .drain_inputs()
            .into_iter()
            .map(window_event_to_input)
            .collect()
    }

    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.inner.drain_a11y_actions()
    }

    fn pump(&mut self) -> bool {
        self.inner.pump()
    }

    fn minimize(&mut self) {
        self.inner.minimize();
    }

    fn toggle_maximize(&mut self) {
        self.inner.toggle_maximize();
    }

    fn close(&mut self) {
        self.inner.close();
    }

    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        self.inner.wait_for_next_frame(active, timeout_ms);
    }
}

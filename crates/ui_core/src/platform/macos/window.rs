use raw_window_handle::{AppKitDisplayHandle, RawDisplayHandle, RawWindowHandle};

use crate::{
    error::PlatformError,
    math::{LogicalRect, LogicalSize, ScaleFactor},
    platform::{
        PlatformWindow, WindowConfig,
        macos::{display_link::DisplayLinkPacer, ime::MacOsImeBridge, view::MetalViewConfig},
    },
    style::Cursor,
};

pub struct MacOsWindow {
    title: String,
    size: LogicalSize,
    scale: ScaleFactor,
    cursor: Cursor,
    view_config: MetalViewConfig,
    display_link: DisplayLinkPacer,
    ime: MacOsImeBridge,
    modal_blocked: bool,
    closed: bool,
}

impl MacOsWindow {
    pub fn new(config: &WindowConfig) -> Self {
        Self {
            title: config.title.clone(),
            size: config.size,
            scale: ScaleFactor::ONE,
            cursor: Cursor::Default,
            view_config: MetalViewConfig::default(),
            display_link: DisplayLinkPacer::default(),
            ime: MacOsImeBridge::new(),
            modal_blocked: false,
            closed: false,
        }
    }

    pub fn set_modal_blocked(&mut self, blocked: bool) {
        self.modal_blocked = blocked;
        self.view_config.modal_event_intercept = blocked;
    }

    pub fn is_modal_blocked(&self) -> bool {
        self.modal_blocked
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    pub fn view_config(&self) -> MetalViewConfig {
        self.view_config
    }

    pub fn display_link_mut(&mut self) -> &mut DisplayLinkPacer {
        &mut self.display_link
    }

    pub fn ime_mut(&mut self) -> &mut MacOsImeBridge {
        &mut self.ime
    }

    pub fn close_requested(&self) -> bool {
        self.closed
    }

    pub fn is_system_dark_mode() -> bool {
        true
    }
}

impl PlatformWindow for MacOsWindow {
    fn raw_window_handle(&self) -> Result<RawWindowHandle, PlatformError> {
        Err(PlatformError::WindowCreate(
            "AppKit NSView handle requires attached NSWindow".into(),
        ))
    }

    fn raw_display_handle(&self) -> Result<RawDisplayHandle, PlatformError> {
        Ok(RawDisplayHandle::AppKit(AppKitDisplayHandle::new()))
    }

    fn size(&self) -> LogicalSize {
        self.size
    }

    fn scale_factor(&self) -> ScaleFactor {
        self.scale
    }

    fn refresh_rate_hz(&self) -> f64 {
        self.display_link.preferred_hz()
    }

    fn set_title(&mut self, title: &str) {
        self.title = title.to_owned();
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor = cursor;
    }

    fn set_ime_spot(&mut self, rect: LogicalRect) {
        self.ime.set_caret_rect(rect);
    }

    fn request_redraw(&self) {}

    fn close(&mut self) {
        self.closed = true;
    }
}

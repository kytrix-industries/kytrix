use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

use crate::{
    error::PlatformError,
    math::{LogicalRect, LogicalSize, ScaleFactor, px},
    platform::{
        PlatformWindow, WindowConfig,
        linux::{
            cursor::WaylandCursorState, ime::WaylandTextInputV3, surface::WaylandSurfaceState,
        },
    },
    style::Cursor,
};

pub struct WaylandWindow {
    title: String,
    surface: WaylandSurfaceState,
    cursor: WaylandCursorState,
    ime: WaylandTextInputV3,
    closed: bool,
}

impl WaylandWindow {
    pub fn new(config: &WindowConfig) -> Self {
        Self {
            title: config.title.clone(),
            surface: WaylandSurfaceState {
                logical_width: config.size.width.value().round().max(1.0) as u32,
                logical_height: config.size.height.value().round().max(1.0) as u32,
                ..Default::default()
            },
            cursor: WaylandCursorState::default(),
            ime: WaylandTextInputV3::default(),
            closed: false,
        }
    }

    pub fn surface_state_mut(&mut self) -> &mut WaylandSurfaceState {
        &mut self.surface
    }

    pub fn ime_mut(&mut self) -> &mut WaylandTextInputV3 {
        &mut self.ime
    }

    pub fn close_requested(&self) -> bool {
        self.closed
    }

    pub fn is_system_dark_mode() -> bool {
        true
    }
}

impl PlatformWindow for WaylandWindow {
    fn raw_window_handle(&self) -> Result<RawWindowHandle, PlatformError> {
        Err(PlatformError::WindowCreate(
            "Wayland wl_surface handle requires active Wayland connection".into(),
        ))
    }

    fn raw_display_handle(&self) -> Result<RawDisplayHandle, PlatformError> {
        Err(PlatformError::WindowCreate(
            "Wayland wl_display handle requires active Wayland connection".into(),
        ))
    }

    fn size(&self) -> LogicalSize {
        LogicalSize::new(
            px(self.surface.logical_width as f32),
            px(self.surface.logical_height as f32),
        )
    }

    fn scale_factor(&self) -> ScaleFactor {
        ScaleFactor::new(self.surface.scale_factor())
    }

    fn refresh_rate_hz(&self) -> f64 {
        self.surface.refresh_hz()
    }

    fn set_title(&mut self, title: &str) {
        self.title = title.to_owned();
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.cursor.cursor = cursor;
    }

    fn set_ime_spot(&mut self, rect: LogicalRect) {
        self.ime.set_cursor_rect(rect);
    }

    fn request_redraw(&self) {}

    fn close(&mut self) {
        self.closed = true;
    }
}

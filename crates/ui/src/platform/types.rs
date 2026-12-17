use accesskit::ActionRequest;

use crate::{
    app::Window,
    error::{EngineError, PlatformError},
    event::{EditorImeSnapshot, InputKind},
    math::{LogicalSize, ScaleFactor},
    runtime::types::Dispatcher,
    style::Cursor,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChromeLayout {
    pub titlebar_height: i32,
    pub resize_border: i32,
    pub maximize_button_rect: Option<[i32; 4]>,
    pub drag_rects: Vec<[i32; 4]>,
}

pub trait Clipboard {
    fn get_text(&mut self) -> Result<String, PlatformError>;
    fn set_text(&mut self, text: &str) -> Result<(), PlatformError>;
}

impl Clipboard for String {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        Ok(self.clone())
    }
    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.clear();
        self.push_str(text);
        Ok(())
    }
}

pub(crate) trait PlatformHost {
    fn size(&self) -> LogicalSize;
    fn scale_factor(&self) -> ScaleFactor;
    fn refresh_rate_hz(&self) -> f64;
    fn is_maximized(&self) -> bool;
    fn is_minimized(&self) -> bool;
    fn close_requested(&self) -> bool;
    fn uses_macos_chrome(&self) -> bool;
    fn macos_traffic_light_inset(&self) -> f32 {
        0.0
    }
    fn dispatcher(&self) -> Dispatcher;
    fn take_clipboard(&mut self) -> Box<dyn Clipboard>;
    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError>;
    fn open_external_url(&mut self, url: &str);
    fn set_title(&mut self, title: &str);
    fn set_dark_mode(&mut self, dark: bool);
    fn set_cursor(&mut self, cursor: Cursor);
    fn set_chrome_layout(&mut self, chrome: ChromeLayout);
    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>);
    fn sync_a11y(&mut self, window: &mut Window);
    fn drain_inputs(&mut self) -> Vec<InputKind>;
    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest>;
    fn pump(&mut self) -> bool;
    fn pump_with_modal_step(
        &mut self,
        _on_modal_step: &mut dyn FnMut(&mut dyn PlatformHost) -> Result<(), EngineError>,
    ) -> Result<bool, EngineError> {
        Ok(self.pump())
    }
    fn minimize(&mut self);
    fn toggle_maximize(&mut self);
    fn close(&mut self);
    fn is_in_modal_loop(&self) -> bool {
        false
    }
    fn pending_geometry(&self) -> Option<(LogicalSize, ScaleFactor)> {
        None
    }
    fn hold_before_input_sample(&mut self, _ewma_frame_ms: f64, _will_reconfigure_resize: bool) {}
    fn reveal_after_first_present(&mut self) {}
    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64);
}

use std::sync::Arc;

use parking_lot::Mutex;

use crate::{error::PlatformError, platform::types::Clipboard};

#[derive(Clone, Default)]
pub struct WaylandClipboard {
    buffer: Arc<Mutex<String>>,
}

impl WaylandClipboard {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn set_shared(&self, text: &str) {
        let mut g = self.buffer.lock();
        g.clear();
        g.push_str(text);
    }
}

impl Clipboard for WaylandClipboard {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        Ok(self.buffer.lock().clone())
    }
    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.set_shared(text);
        Ok(())
    }
}

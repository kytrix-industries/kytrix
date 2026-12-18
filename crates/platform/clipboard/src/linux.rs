use crate::{
    api::{Clipboard, MemoryClipboard},
    error::ClipboardError,
};

#[derive(Clone, Default)]
pub struct WaylandClipboard {
    inner: MemoryClipboard,
}

impl WaylandClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_shared(&self, text: &str) {
        let mut copy = self.inner.clone();
        let _ = copy.set_text(text);
    }
}

impl Clipboard for WaylandClipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        self.inner.get_text()
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        self.inner.set_text(text)
    }
}

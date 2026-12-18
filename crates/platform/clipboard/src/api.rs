use std::sync::Arc;

use parking_lot::Mutex;

use crate::error::ClipboardError;

pub trait Clipboard: Send {
    fn get_text(&mut self) -> Result<String, ClipboardError>;
    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError>;
}

#[derive(Clone, Default)]
pub struct MemoryClipboard {
    buffer: Arc<Mutex<String>>,
}

impl MemoryClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_shared(buffer: Arc<Mutex<String>>) -> Self {
        Self { buffer }
    }

    pub fn snapshot(&self) -> String {
        self.buffer.lock().clone()
    }
}

impl Clipboard for MemoryClipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        Ok(self.buffer.lock().clone())
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        let mut guard = self.buffer.lock();
        guard.clear();
        guard.push_str(text);
        Ok(())
    }
}

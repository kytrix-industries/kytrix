use crate::{error::PlatformError, platform::Clipboard};

#[derive(Default)]
pub struct WaylandClipboard {
    clipboard_text: String,
    primary_selection_text: String,
}

impl WaylandClipboard {
    pub fn get_primary_selection(&self) -> &str {
        &self.primary_selection_text
    }

    pub fn set_primary_selection(&mut self, text: impl Into<String>) {
        self.primary_selection_text = text.into();
    }
}

impl Clipboard for WaylandClipboard {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        Ok(self.clipboard_text.clone())
    }

    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.clipboard_text = text.to_owned();
        Ok(())
    }
}

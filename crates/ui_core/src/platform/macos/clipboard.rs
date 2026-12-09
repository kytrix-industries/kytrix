use crate::{error::PlatformError, platform::Clipboard};

#[derive(Default)]
pub struct MacOsClipboard {
    cached: String,
}

impl Clipboard for MacOsClipboard {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        Ok(self.cached.clone())
    }

    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.cached = text.to_owned();
        Ok(())
    }
}

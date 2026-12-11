use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

use crate::{error::PlatformError, platform::types::Clipboard};

pub(crate) trait PasteboardOps {
    fn read_string(&self) -> Option<String>;
    fn write_string(&self, text: &str) -> bool;
}

pub(crate) struct RealPasteboardOps;

impl PasteboardOps for RealPasteboardOps {
    fn read_string(&self) -> Option<String> {
        let pb = NSPasteboard::generalPasteboard();
        unsafe { pb.stringForType(NSPasteboardTypeString) }.map(|s| s.to_string())
    }
    fn write_string(&self, text: &str) -> bool {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let ns = NSString::from_str(text);
        unsafe { pb.setString_forType(&ns, NSPasteboardTypeString) }
    }
}

pub(crate) fn clipboard_get_text(ops: &dyn PasteboardOps) -> Result<String, PlatformError> {
    ops.read_string()
        .ok_or_else(|| PlatformError::Clipboard("pasteboard has no string".into()))
}

pub(crate) fn clipboard_set_text(ops: &dyn PasteboardOps, text: &str) -> Result<(), PlatformError> {
    if ops.write_string(text) {
        Ok(())
    } else {
        Err(PlatformError::Clipboard(
            "failed to write macOS pasteboard".into(),
        ))
    }
}

pub(crate) struct MacOsClipboard;

impl MacOsClipboard {
    pub fn new() -> Self {
        Self
    }
}

impl Clipboard for MacOsClipboard {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        clipboard_get_text(&RealPasteboardOps)
    }
    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        clipboard_set_text(&RealPasteboardOps, text)
    }
}

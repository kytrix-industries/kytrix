use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

use crate::{api::Clipboard, error::ClipboardError};

pub(crate) trait PasteboardOps: Sync {
    fn read_string(&self) -> Option<String>;
    fn write_string(&self, text: &str) -> bool;
}

struct RealPasteboardOps;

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

pub(crate) fn clipboard_get_text(ops: &dyn PasteboardOps) -> Result<String, ClipboardError> {
    ops.read_string()
        .ok_or_else(|| ClipboardError("pasteboard has no string".into()))
}

pub(crate) fn clipboard_set_text(
    ops: &dyn PasteboardOps,
    text: &str,
) -> Result<(), ClipboardError> {
    if ops.write_string(text) {
        Ok(())
    } else {
        Err(ClipboardError("failed to write macOS pasteboard".into()))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MacOsClipboard;

impl MacOsClipboard {
    pub fn new() -> Self {
        Self
    }
}

impl Clipboard for MacOsClipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        clipboard_get_text(&RealPasteboardOps)
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        clipboard_set_text(&RealPasteboardOps, text)
    }
}

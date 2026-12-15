use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

use crate::platform::macos::clipboard::PasteboardOps;

pub(crate) struct RealPasteboardOps;

pub(crate) fn real_pasteboard_ops() -> &'static dyn PasteboardOps {
    &RealPasteboardOps
}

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

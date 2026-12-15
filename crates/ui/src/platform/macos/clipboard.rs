use parking_lot::Mutex;

use crate::{
    error::PlatformError,
    platform::{macos::clipboard_ffi::real_pasteboard_ops, types::Clipboard},
};

pub(crate) trait PasteboardOps: Sync {
    fn read_string(&self) -> Option<String>;
    fn write_string(&self, text: &str) -> bool;
}

static PASTEBOARD_OPS_FN: Mutex<fn() -> &'static dyn PasteboardOps> =
    Mutex::new(real_pasteboard_ops);

pub(crate) fn replace_pasteboard_ops(
    f: fn() -> &'static dyn PasteboardOps,
) -> fn() -> &'static dyn PasteboardOps {
    std::mem::replace(&mut *PASTEBOARD_OPS_FN.lock(), f)
}

fn active_pasteboard_ops() -> &'static dyn PasteboardOps {
    let f = *PASTEBOARD_OPS_FN.lock();
    f()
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
        clipboard_get_text(active_pasteboard_ops())
    }
    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        clipboard_set_text(active_pasteboard_ops(), text)
    }
}

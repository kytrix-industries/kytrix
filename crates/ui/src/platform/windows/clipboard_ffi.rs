use windows::Win32::{
    Foundation::{HANDLE, HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
        },
        Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

use crate::{
    error::PlatformError,
    platform::windows::clipboard::{
        ClipboardApi, alloc_and_write_unicode_text, clipboard_err, decode_locked_utf16,
    },
};

pub(crate) struct RealWin32ClipboardApi;

pub(crate) fn real_clipboard_api() -> &'static dyn ClipboardApi {
    &RealWin32ClipboardApi
}

impl ClipboardApi for RealWin32ClipboardApi {
    fn open(&self, owner: HWND) -> bool {
        unsafe { OpenClipboard(Some(owner)) }.is_ok()
    }
    fn close(&self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
    fn empty(&self) -> Result<(), PlatformError> {
        unsafe { EmptyClipboard() }.map_err(clipboard_err)
    }
    fn get_unicode_text(&self) -> Result<String, PlatformError> {
        let h = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }.map_err(clipboard_err)?;
        let (hg, max) = (HGLOBAL(h.0), unsafe { GlobalSize(HGLOBAL(h.0)) } / 2);
        let p = unsafe { GlobalLock(hg) } as *const u16;
        decode_locked_utf16(p, max, &mut || unsafe {
            let _ = GlobalUnlock(hg);
        })
    }
    fn set_unicode_text(&self, wide: &[u16]) -> Result<(), PlatformError> {
        alloc_and_write_unicode_text(std::mem::size_of_val(wide), wide, &mut |hg| {
            unsafe { SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hg.0))) }
                .map(|_| ())
                .map_err(clipboard_err)
        })
    }
}

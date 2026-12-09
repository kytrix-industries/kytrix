use std::ptr;

use windows::Win32::{
    Foundation::{HANDLE, HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

use crate::{error::PlatformError, platform::Clipboard};

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn open_clipboard_bounded(owner: HWND) -> Result<ClipboardGuard, PlatformError> {
    for _ in 0..8 {
        if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
            return Ok(ClipboardGuard);
        }
        std::thread::yield_now();
    }
    Err(PlatformError::Clipboard("clipboard busy".into()))
}

#[derive(Default)]
pub struct Win32Clipboard {
    owner: HWND,
}

impl Win32Clipboard {
    pub fn new(owner: HWND) -> Self {
        Self { owner }
    }
}

impl Clipboard for Win32Clipboard {
    fn get_text(&mut self) -> Result<String, PlatformError> {
        let _guard = open_clipboard_bounded(self.owner)?;
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }
            .map_err(|e| PlatformError::Clipboard(e.to_string().into()))?;
        let hglobal = HGLOBAL(handle.0);
        let ptr_u16 = unsafe { GlobalLock(hglobal) } as *const u16;
        if ptr_u16.is_null() {
            return Err(PlatformError::Clipboard("failed to lock clipboard".into()));
        }
        let mut len = 0usize;
        unsafe {
            while *ptr_u16.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr_u16, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hglobal);
            Ok(text)
        }
    }

    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        let _guard = open_clipboard_bounded(self.owner)?;
        unsafe { EmptyClipboard() }.map_err(|e| PlatformError::Clipboard(e.to_string().into()))?;
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }
            .map_err(|e| PlatformError::Clipboard(e.to_string().into()))?;
        let dst = unsafe { GlobalLock(hglobal) } as *mut u16;
        if dst.is_null() {
            return Err(PlatformError::Clipboard(
                "failed to lock global alloc".into(),
            ));
        }
        unsafe {
            ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            let _ = GlobalUnlock(hglobal);
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hglobal.0)))
                .map_err(|e| PlatformError::Clipboard(e.to_string().into()))?;
        }
        Ok(())
    }
}

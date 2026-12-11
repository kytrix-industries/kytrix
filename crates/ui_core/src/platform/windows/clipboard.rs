use std::ptr;

use windows::Win32::{
    Foundation::*,
    System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT},
};

use crate::{
    error::PlatformError,
    platform::{types::Clipboard, windows::window::to_wide},
};

fn with_clipboard<R>(
    owner: HWND,
    f: impl FnOnce() -> Result<R, PlatformError>,
) -> Result<R, PlatformError> {
    for _ in 0..8 {
        if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
            let res = f();
            unsafe {
                let _ = CloseClipboard();
            }
            return res;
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
        with_clipboard(self.owner, || {
            let h = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }
                .map_err(|e| PlatformError::Clipboard(e.to_string().into()))?;
            let (hg, max) = (HGLOBAL(h.0), unsafe { GlobalSize(HGLOBAL(h.0)) } / 2);
            let p = unsafe { GlobalLock(hg) } as *const u16;
            if p.is_null() {
                return Err(PlatformError::Clipboard("failed to lock clipboard".into()));
            }
            unsafe {
                let len = (0..max).take_while(|&i| *p.add(i) != 0).count();
                let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
                let _ = GlobalUnlock(hg);
                Ok(text)
            }
        })
    }

    fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        with_clipboard(self.owner, || {
            let err = |e: windows::core::Error| PlatformError::Clipboard(e.to_string().into());
            unsafe { EmptyClipboard() }.map_err(err)?;
            let wide = to_wide(text);
            let hg = unsafe { GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) }.map_err(err)?;
            let dst = unsafe { GlobalLock(hg) } as *mut u16;
            if dst.is_null() {
                unsafe {
                    let _ = GlobalFree(Some(hg));
                }
                return Err(PlatformError::Clipboard(
                    "failed to lock global alloc".into(),
                ));
            }
            unsafe {
                ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                let _ = GlobalUnlock(hg);
                if let Err(e) = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hg.0))) {
                    let _ = GlobalFree(Some(hg));
                    return Err(err(e));
                }
            }
            Ok(())
        })
    }
}

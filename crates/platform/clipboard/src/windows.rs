use std::{ffi::c_void, ptr};

use windows::Win32::{
    Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::CF_UNICODETEXT,
    },
};

use crate::{api::Clipboard, error::ClipboardError};

pub(crate) trait ClipboardApi: Sync {
    fn open(&self, owner: HWND) -> bool;
    fn close(&self);
    fn empty(&self) -> Result<(), ClipboardError>;
    fn get_unicode_text(&self) -> Result<String, ClipboardError>;
    fn set_unicode_text(&self, wide: &[u16]) -> Result<(), ClipboardError>;
}

struct RealWin32ClipboardApi;

impl ClipboardApi for RealWin32ClipboardApi {
    fn open(&self, owner: HWND) -> bool {
        unsafe { OpenClipboard(Some(owner)) }.is_ok()
    }

    fn close(&self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }

    fn empty(&self) -> Result<(), ClipboardError> {
        unsafe { EmptyClipboard() }.map_err(clipboard_err)
    }

    fn get_unicode_text(&self) -> Result<String, ClipboardError> {
        let h = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }.map_err(clipboard_err)?;
        let (hg, max) = (HGLOBAL(h.0), unsafe { GlobalSize(HGLOBAL(h.0)) } / 2);
        let p = unsafe { GlobalLock(hg) } as *const u16;
        decode_locked_utf16(p, max, &mut || unsafe {
            let _ = GlobalUnlock(hg);
        })
    }

    fn set_unicode_text(&self, wide: &[u16]) -> Result<(), ClipboardError> {
        alloc_and_write_unicode_text(std::mem::size_of_val(wide), wide, &mut |hg| {
            unsafe { SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hg.0))) }
                .map(|_| ())
                .map_err(clipboard_err)
        })
    }
}

pub(crate) fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub(crate) fn clipboard_err(e: windows::core::Error) -> ClipboardError {
    ClipboardError(e.to_string().into())
}

struct ScopeUnlock<'a>(&'a mut dyn FnMut());

impl Drop for ScopeUnlock<'_> {
    fn drop(&mut self) {
        (self.0)();
    }
}

struct GlobalAllocGuard(Option<HGLOBAL>);

impl Drop for GlobalAllocGuard {
    fn drop(&mut self) {
        if let Some(hg) = self.0.take() {
            unsafe {
                let _ = GlobalFree(Some(hg));
            }
        }
    }
}

pub(crate) fn alloc_and_write_unicode_text(
    bytes: usize,
    wide: &[u16],
    commit: &mut dyn FnMut(HGLOBAL) -> Result<(), ClipboardError>,
) -> Result<(), ClipboardError> {
    if bytes == 0 {
        return Err(ClipboardError("empty clipboard allocation".into()));
    }
    let hg = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }.map_err(clipboard_err)?;
    let mut guard = GlobalAllocGuard(Some(hg));
    let dst = unsafe { GlobalLock(hg) } as *mut u16;
    write_locked_utf16(
        dst,
        wide,
        &mut || unsafe {
            let _ = GlobalUnlock(hg);
        },
        &mut || commit(hg),
    )?;
    guard.0 = None;
    Ok(())
}

pub(crate) fn decode_locked_utf16(
    p: *const u16,
    max: usize,
    unlock: &mut dyn FnMut(),
) -> Result<String, ClipboardError> {
    if p.is_null() {
        return Err(ClipboardError("failed to lock clipboard".into()));
    }
    let _unlock = ScopeUnlock(unlock);
    let text = unsafe {
        let len = (0..max).take_while(|&i| *p.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    };
    Ok(text)
}

pub(crate) fn write_locked_utf16(
    dst: *mut u16,
    wide: &[u16],
    unlock: &mut dyn FnMut(),
    commit: &mut dyn FnMut() -> Result<(), ClipboardError>,
) -> Result<(), ClipboardError> {
    if dst.is_null() {
        return Err(ClipboardError("failed to lock global alloc".into()));
    }
    let unlock_guard = ScopeUnlock(unlock);
    unsafe {
        ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
    }
    drop(unlock_guard);
    commit()
}

pub(crate) struct ClipboardGuard<'a> {
    api: &'a dyn ClipboardApi,
}

impl Drop for ClipboardGuard<'_> {
    fn drop(&mut self) {
        self.api.close();
    }
}

pub(crate) fn open_clipboard_with_retry(
    api: &dyn ClipboardApi,
    owner: HWND,
) -> Result<ClipboardGuard<'_>, ClipboardError> {
    for _ in 0..8 {
        if api.open(owner) {
            return Ok(ClipboardGuard { api });
        }
        std::thread::yield_now();
    }
    Err(ClipboardError("clipboard busy".into()))
}

pub(crate) fn clipboard_get_text(
    api: &dyn ClipboardApi,
    owner: HWND,
) -> Result<String, ClipboardError> {
    let _guard = open_clipboard_with_retry(api, owner)?;
    api.get_unicode_text()
}

pub(crate) fn clipboard_set_text(
    api: &dyn ClipboardApi,
    owner: HWND,
    text: &str,
) -> Result<(), ClipboardError> {
    let wide = to_wide(text);
    let _guard = open_clipboard_with_retry(api, owner)?;
    api.empty()?;
    api.set_unicode_text(&wide)
}

pub struct Win32Clipboard {
    owner_hwnd: isize,
}

impl Win32Clipboard {
    pub fn new(owner_hwnd: isize) -> Self {
        Self { owner_hwnd }
    }
}

impl Clipboard for Win32Clipboard {
    fn get_text(&mut self) -> Result<String, ClipboardError> {
        clipboard_get_text(&RealWin32ClipboardApi, HWND(self.owner_hwnd as *mut c_void))
    }

    fn set_text(&mut self, text: &str) -> Result<(), ClipboardError> {
        clipboard_set_text(
            &RealWin32ClipboardApi,
            HWND(self.owner_hwnd as *mut c_void),
            text,
        )
    }
}

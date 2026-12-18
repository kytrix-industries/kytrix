use std::sync::Arc;

use parking_lot::Mutex;

use crate::{
    api::{Clipboard, MemoryClipboard},
    error::ClipboardError,
};

fn assert_send<T: Send>() {}

#[test]
fn memory_clipboard_roundtrip_shared_buffer_and_error_formatting() {
    assert_send::<MemoryClipboard>();
    assert_send::<Box<dyn Clipboard>>();

    let err = ClipboardError("boom".into());
    let cloned = err.clone();
    assert_eq!(err.to_string(), "clipboard error: boom");
    assert_eq!(cloned, err);

    let mut mem = MemoryClipboard::new();
    assert_eq!(mem.snapshot(), "");
    assert_eq!(mem.get_text().expect("empty"), "");

    mem.set_text("alpha").expect("set alpha");
    assert_eq!(mem.snapshot(), "alpha");
    assert_eq!(mem.get_text().expect("get alpha"), "alpha");

    mem.set_text("βeta-🚀").expect("set unicode");
    assert_eq!(mem.get_text().expect("get unicode"), "βeta-🚀");

    let shared = Arc::new(Mutex::new(String::from("init")));
    let mut a = MemoryClipboard::with_shared(Arc::clone(&shared));
    let mut b = MemoryClipboard::with_shared(shared);
    assert_eq!(a.get_text().expect("get a"), "init");
    b.set_text("shared-next").expect("set b");
    assert_eq!(a.get_text().expect("get updated a"), "shared-next");
    assert_eq!(b.snapshot(), "shared-next");
}

#[cfg(target_os = "windows")]
#[test]
fn win32_clipboard_utf16_retry_alloc_and_mock_api_roundtrip() {
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::{
        Win32::Foundation::{E_FAIL, GlobalFree, HGLOBAL, HWND},
        core::Error as WinError,
    };

    use crate::windows::{
        ClipboardApi, Win32Clipboard, alloc_and_write_unicode_text, clipboard_err,
        clipboard_get_text, clipboard_set_text, decode_locked_utf16, open_clipboard_with_retry,
        to_wide, write_locked_utf16,
    };

    assert_send::<Win32Clipboard>();
    let _clip = Win32Clipboard::new(0);

    assert_eq!(to_wide(""), vec![0]);
    assert_eq!(to_wide("A🚀"), vec![b'A' as u16, 0xD83D, 0xDE80, 0]);

    let win_err = clipboard_err(WinError::from(E_FAIL));
    assert!(!win_err.0.is_empty());

    let mut ok_wr = |_: HGLOBAL| Ok(());
    assert!(ok_wr(HGLOBAL::default()).is_ok());
    assert_eq!(
        alloc_and_write_unicode_text(0, &[], &mut ok_wr),
        Err(ClipboardError("empty clipboard allocation".into()))
    );
    assert!(alloc_and_write_unicode_text(usize::MAX, &[65, 0], &mut ok_wr).is_err());
    assert_eq!(
        alloc_and_write_unicode_text(4, &[65, 0], &mut |_| Err(ClipboardError("fail".into()))),
        Err(ClipboardError("fail".into()))
    );
    assert!(
        alloc_and_write_unicode_text(4, &[65, 0], &mut |hg| {
            unsafe {
                let _ = GlobalFree(Some(hg));
            }
            Ok(())
        })
        .is_ok()
    );

    let unlocked = std::cell::Cell::new(false);
    let mut unlock_cb = || {
        unlocked.set(true);
    };
    let mut ok_commit = || Ok(());
    let buf = [b'A' as u16, 0];
    let mut dst = [0u16; 2];
    assert_eq!(
        decode_locked_utf16(std::ptr::null(), 0, &mut unlock_cb),
        Err(ClipboardError("failed to lock clipboard".into()))
    );
    assert!(!unlocked.get());
    assert_eq!(
        decode_locked_utf16(buf.as_ptr(), 2, &mut unlock_cb).expect("decode utf16"),
        "A"
    );
    assert!(unlocked.get());

    let no_nul = [b'X' as u16, b'Y' as u16];
    let mut dummy_unlock = || {};
    assert_eq!(
        decode_locked_utf16(no_nul.as_ptr(), 2, &mut dummy_unlock).expect("bounded decode"),
        "XY"
    );

    assert_eq!(
        write_locked_utf16(
            std::ptr::null_mut(),
            &buf,
            &mut dummy_unlock,
            &mut ok_commit
        ),
        Err(ClipboardError("failed to lock global alloc".into()))
    );
    let write_unlocked = std::cell::Cell::new(false);
    let saw_unlocked_in_commit = std::cell::Cell::new(false);
    let write_res = {
        let mut on_unlock = || {
            write_unlocked.set(true);
        };
        write_locked_utf16(dst.as_mut_ptr(), &buf, &mut on_unlock, &mut || {
            saw_unlocked_in_commit.set(write_unlocked.get());
            Ok(())
        })
    };
    assert!(write_res.is_ok());
    assert!(write_unlocked.get());
    assert!(saw_unlocked_in_commit.get());
    assert_eq!(dst, buf);

    struct FailOpenClip;
    impl ClipboardApi for FailOpenClip {
        fn open(&self, _: HWND) -> bool {
            false
        }
        fn close(&self) {}
        fn empty(&self) -> Result<(), ClipboardError> {
            Ok(())
        }
        fn get_unicode_text(&self) -> Result<String, ClipboardError> {
            Ok(String::new())
        }
        fn set_unicode_text(&self, _: &[u16]) -> Result<(), ClipboardError> {
            Ok(())
        }
    }

    struct FailEmptyClip;
    impl ClipboardApi for FailEmptyClip {
        fn open(&self, _: HWND) -> bool {
            true
        }
        fn close(&self) {}
        fn empty(&self) -> Result<(), ClipboardError> {
            Err(ClipboardError("empty".into()))
        }
        fn get_unicode_text(&self) -> Result<String, ClipboardError> {
            Ok(String::new())
        }
        fn set_unicode_text(&self, _: &[u16]) -> Result<(), ClipboardError> {
            Ok(())
        }
    }

    struct FlakyMockClip {
        open_attempts: AtomicU32,
        fail_after: u32,
        closes: AtomicU32,
        fail_set: bool,
        text: Mutex<String>,
    }

    impl ClipboardApi for FlakyMockClip {
        fn open(&self, _: HWND) -> bool {
            let n = self.open_attempts.fetch_add(1, Ordering::Relaxed);
            n >= self.fail_after
        }
        fn close(&self) {
            self.closes.fetch_add(1, Ordering::Relaxed);
        }
        fn empty(&self) -> Result<(), ClipboardError> {
            self.text.lock().clear();
            Ok(())
        }
        fn get_unicode_text(&self) -> Result<String, ClipboardError> {
            Ok(self.text.lock().clone())
        }
        fn set_unicode_text(&self, wide: &[u16]) -> Result<(), ClipboardError> {
            if self.fail_set {
                return Err(ClipboardError("set failed".into()));
            }
            let len = wide.iter().take_while(|&&c| c != 0).count();
            *self.text.lock() = String::from_utf16_lossy(&wide[..len]);
            Ok(())
        }
    }

    assert_eq!(
        open_clipboard_with_retry(&FailOpenClip, HWND::default()).err(),
        Some(ClipboardError("clipboard busy".into()))
    );
    assert!(clipboard_get_text(&FailOpenClip, HWND::default()).is_err());
    assert!(clipboard_set_text(&FailOpenClip, HWND::default(), "hi").is_err());
    assert!(clipboard_set_text(&FailEmptyClip, HWND::default(), "hi").is_err());

    let retry_ok = FlakyMockClip {
        open_attempts: AtomicU32::new(0),
        fail_after: 2,
        closes: AtomicU32::new(0),
        fail_set: false,
        text: Mutex::new(String::new()),
    };
    {
        let _guard = open_clipboard_with_retry(&retry_ok, HWND::default()).expect("retry ok");
    }
    assert_eq!(retry_ok.open_attempts.load(Ordering::Relaxed), 3);
    assert_eq!(retry_ok.closes.load(Ordering::Relaxed), 1);

    clipboard_set_text(&retry_ok, HWND::default(), "isolated-win32-🚀").expect("set mock");
    assert_eq!(
        clipboard_get_text(&retry_ok, HWND::default()).expect("get mock"),
        "isolated-win32-🚀"
    );
    assert_eq!(retry_ok.closes.load(Ordering::Relaxed), 3);

    let fail_set = FlakyMockClip {
        open_attempts: AtomicU32::new(0),
        fail_after: 0,
        closes: AtomicU32::new(0),
        fail_set: true,
        text: Mutex::new(String::from("prev")),
    };
    assert_eq!(
        clipboard_set_text(&fail_set, HWND::default(), "next"),
        Err(ClipboardError("set failed".into()))
    );
    assert_eq!(fail_set.closes.load(Ordering::Relaxed), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_clipboard_pasteboard_ops_mock_paths() {
    use crate::macos::{MacOsClipboard, PasteboardOps, clipboard_get_text, clipboard_set_text};

    assert_send::<MacOsClipboard>();
    let _clip = MacOsClipboard::new();

    struct ErrPasteboard;
    impl PasteboardOps for ErrPasteboard {
        fn read_string(&self) -> Option<String> {
            None
        }
        fn write_string(&self, _: &str) -> bool {
            false
        }
    }

    struct StatefulPasteboard(Mutex<Option<String>>);
    impl PasteboardOps for StatefulPasteboard {
        fn read_string(&self) -> Option<String> {
            self.0.lock().clone()
        }
        fn write_string(&self, text: &str) -> bool {
            *self.0.lock() = Some(text.to_owned());
            true
        }
    }

    assert_eq!(
        clipboard_get_text(&ErrPasteboard),
        Err(ClipboardError("pasteboard has no string".into()))
    );
    assert_eq!(
        clipboard_set_text(&ErrPasteboard, "x"),
        Err(ClipboardError("failed to write macOS pasteboard".into()))
    );

    let pb = StatefulPasteboard(Mutex::new(None));
    assert!(clipboard_get_text(&pb).is_err());
    clipboard_set_text(&pb, "isolated-macos-🚀").expect("set mock");
    assert_eq!(
        clipboard_get_text(&pb).expect("get mock"),
        "isolated-macos-🚀"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn wayland_clipboard_shared_roundtrip() {
    use crate::linux::WaylandClipboard;

    assert_send::<WaylandClipboard>();
    let mut a = WaylandClipboard::new();
    let mut b = a.clone();
    assert_eq!(a.get_text().expect("empty"), "");
    a.set_text("hello-wayland").expect("set");
    assert_eq!(b.get_text().expect("get"), "hello-wayland");
    b.set_shared("shared-wayland");
    assert_eq!(a.get_text().expect("get shared"), "shared-wayland");
}

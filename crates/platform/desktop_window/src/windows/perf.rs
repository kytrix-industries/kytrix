use std::time::{Duration, Instant};

use windows::Win32::{
    Foundation::{LPARAM, WPARAM},
    UI::WindowsAndMessaging::{SendMessageW, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_SIZE},
};

use super::{stealth::Win32StealthGuard, window::Win32Window};
use crate::types::{Dispatcher, SizeF, WindowConfig};

pub fn bench_modal_wm_size_nonblocking_us(iters: usize) -> f64 {
    let _stealth = Win32StealthGuard::enter();
    let cfg = WindowConfig {
        title: String::from("Kytrix Modal WM_SIZE Bench"),
        size: SizeF::new(640.0, 480.0),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let win = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hidden win");
    let hwnd = win.hwnd();
    unsafe {
        let _ = SendMessageW(hwnd, WM_ENTERSIZEMOVE, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for i in 0..n {
        let w = 640usize + (i % 64) * 4;
        let h = 480usize + (i % 64) * 3;
        let lp = LPARAM(((h << 16) | w) as isize);
        let t0 = Instant::now();
        unsafe {
            let _ = SendMessageW(hwnd, WM_SIZE, Some(WPARAM(0)), Some(lp));
        }
        samples.push(t0.elapsed());
    }
    unsafe {
        let _ = SendMessageW(hwnd, WM_EXITSIZEMOVE, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    drop(win);
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

use windows::Win32::{
    Foundation::HWND,
    Graphics::Dwm::DwmFlush,
    UI::WindowsAndMessaging::{CW_USEDEFAULT, SHOW_WINDOW_CMD, ShowWindow, WINDOW_EX_STYLE},
};

use super::chrome::apply_window_cloak;

pub(crate) fn real_show_window(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
    unsafe {
        let _ = ShowWindow(hwnd, cmd);
    }
}

pub(crate) fn default_create_config() -> (WINDOW_EX_STYLE, i32, i32) {
    (WINDOW_EX_STYLE::default(), CW_USEDEFAULT, CW_USEDEFAULT)
}

pub(crate) fn noop_post_create(_hwnd: HWND) {}

pub(crate) fn real_reveal_window(hwnd: HWND) {
    apply_window_cloak(hwnd, false);
}

pub(crate) fn real_first_reveal_flush() {
    unsafe {
        let _ = DwmFlush();
    }
}

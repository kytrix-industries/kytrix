use std::sync::Arc;

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Threading::{
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
                TIMER_ALL_ACCESS,
            },
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_MESSAGE,
                MSG, MsgWaitForMultipleObjectsEx, PostMessageW, QS_ALLINPUT, RegisterClassW,
                TranslateMessage, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
                WM_USER, WNDCLASSW,
            },
        },
    },
    core::PCWSTR,
};

use crate::{
    error::PlatformError,
    platform::{
        Dispatcher,
        windows::tsf::{filter_key_message_tsf, peek_message_tsf},
    },
};

pub const WM_UI_WAKE: u32 = WM_USER + 0x41;

pub struct Win32EventLoop {
    wake_hwnd: HWND,
    timer: windows::Win32::Foundation::HANDLE,
    dispatcher: Dispatcher,
}

impl Win32EventLoop {
    pub fn new(dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| PlatformError::Init(e.to_string().into()))?;
        let class_name: Vec<u16> = "KytrixWakeWindow\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wake_wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }
        let wake_hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| PlatformError::Init(e.to_string().into()))?;

        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .map_err(|e| PlatformError::Init(e.to_string().into()))?;

        let raw_hwnd = wake_hwnd.0 as usize;
        dispatcher.attach_waker(Arc::new(move || {
            let h = HWND(raw_hwnd as *mut _);
            unsafe {
                let _ = PostMessageW(Some(h), WM_UI_WAKE, WPARAM(0), LPARAM(0));
            }
        }));

        Ok(Self {
            wake_hwnd,
            timer,
            dispatcher,
        })
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    pub fn arm_high_res_timer_ms(&self, delay_ms: f64) {
        let clamped_ms = delay_ms.clamp(0.1, 60_000.0);
        let due_100ns = -((clamped_ms * 10_000.0).round() as i64).max(1);
        unsafe {
            let _ = SetWaitableTimer(self.timer, &due_100ns, 0, None, None, false);
        }
    }

    pub fn wait_for_events(&self, timeout_ms: Option<f64>) {
        if let Some(ms) = timeout_ms {
            self.arm_high_res_timer_ms(ms);
            let handles = [self.timer];
            unsafe {
                let _ = MsgWaitForMultipleObjectsEx(
                    Some(&handles),
                    windows::Win32::System::Threading::INFINITE,
                    QS_ALLINPUT,
                    windows::Win32::UI::WindowsAndMessaging::MWMO_INPUTAVAILABLE,
                );
            }
        } else {
            unsafe {
                let _ = MsgWaitForMultipleObjectsEx(
                    None,
                    windows::Win32::System::Threading::INFINITE,
                    QS_ALLINPUT,
                    windows::Win32::UI::WindowsAndMessaging::MWMO_INPUTAVAILABLE,
                );
            }
        }
    }

    pub fn pump_messages(&self) -> bool {
        let mut msg = MSG::default();
        while peek_message_tsf(&mut msg) {
            if msg.message == WM_QUIT {
                return false;
            }
            if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
                && filter_key_message_tsf(true, msg.wParam, msg.lParam)
            {
                continue;
            }
            if matches!(msg.message, WM_KEYUP | WM_SYSKEYUP)
                && filter_key_message_tsf(false, msg.wParam, msg.lParam)
            {
                continue;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        self.dispatcher.run_pending();
        true
    }
}

impl Drop for Win32EventLoop {
    fn drop(&mut self) {
        self.dispatcher.detach_waker();
        unsafe {
            let _ = DestroyWindow(self.wake_hwnd);
            let _ = windows::Win32::Foundation::CloseHandle(self.timer);
        }
    }
}

unsafe extern "system" fn wake_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_UI_WAKE {
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

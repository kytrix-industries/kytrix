use std::sync::Arc;

use parking_lot::Mutex;
use windows::{
    Win32::{Foundation::*, System::Threading::*, UI::WindowsAndMessaging::*},
    core::PCWSTR,
};

use crate::{
    error::PlatformError,
    platform::{types::Dispatcher, windows::window::init_dpi_and_class},
};

pub const WM_UI_WAKE: u32 = WM_USER + 0x41;

pub struct Win32EventLoop {
    wake_hwnd: Arc<Mutex<Option<usize>>>,
    timer: HANDLE,
    dispatcher: Dispatcher,
}

impl Win32EventLoop {
    pub fn new(dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        let init_err = |e: windows::core::Error| PlatformError::Init(e.to_string().into());
        let (hinst, cls) =
            init_dpi_and_class("KytrixWakeWindow", Default::default(), Some(wake_wnd_proc))?;
        let raw_hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                PCWSTR(cls.as_ptr()),
                PCWSTR(cls.as_ptr()),
                Default::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinst.into()),
                None,
            )
        }
        .map_err(init_err)?;
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .map_err(|e| {
            unsafe {
                let _ = DestroyWindow(raw_hwnd);
            }
            init_err(e)
        })?;
        let wake_hwnd = Arc::new(Mutex::new(Some(raw_hwnd.0 as usize)));
        let wh = Arc::clone(&wake_hwnd);
        dispatcher.attach_waker(Arc::new(move || {
            if let Some(raw) = *wh.lock() {
                unsafe {
                    let _ =
                        PostMessageW(Some(HWND(raw as *mut _)), WM_UI_WAKE, WPARAM(0), LPARAM(0));
                }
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
        let ms = if delay_ms.is_finite() {
            delay_ms.clamp(0.1, 60_000.0)
        } else {
            0.1
        };
        let due = -((ms * 10_000.0).round() as i64).max(1);
        unsafe {
            let _ = SetWaitableTimer(self.timer, &due, 0, None, None, false);
        }
    }

    pub fn wait_for_events(&self, timeout_ms: Option<f64>) {
        let handles = [self.timer];
        let slice = timeout_ms.map(|ms| {
            self.arm_high_res_timer_ms(ms);
            handles.as_slice()
        });
        unsafe {
            let _ = MsgWaitForMultipleObjectsEx(slice, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }

    pub fn pump_messages(&self) -> bool {
        let mut msg = MSG::default();
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return false;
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
        if let Some(raw) = self.wake_hwnd.lock().take() {
            unsafe {
                let _ = DestroyWindow(HWND(raw as *mut _));
            }
        }
        unsafe {
            let _ = CloseHandle(self.timer);
        }
    }
}

unsafe extern "system" fn wake_wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_UI_WAKE {
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }
}

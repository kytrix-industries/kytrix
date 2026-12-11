use std::sync::Arc;

use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::*, Graphics::DirectComposition::DCompositionWaitForCompositorClock,
        System::Threading::*, UI::WindowsAndMessaging::*,
    },
    core::PCWSTR,
};

use crate::{
    error::PlatformError, platform::windows::window::init_dpi_and_class, runtime::types::Dispatcher,
};

pub const WM_UI_WAKE: u32 = WM_USER + 0x41;

pub(crate) fn clamp_timer_due_100ns(delay_ms: f64) -> i64 {
    let ms = if delay_ms.is_finite() {
        delay_ms.clamp(0.1, 60_000.0)
    } else {
        0.1
    };
    -((ms * 10_000.0).round() as i64).max(1)
}

pub(crate) fn signal_wake(target: Option<(usize, usize)>) {
    if let Some((hwnd_raw, ev_raw)) = target {
        unsafe {
            let _ = SetEvent(HANDLE(ev_raw as *mut _));
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut _)),
                WM_UI_WAKE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub(crate) fn create_wake_window(hinst: HMODULE, cls: &[u16]) -> windows::core::Result<HWND> {
    unsafe {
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
}

pub(crate) fn create_high_res_timer() -> windows::core::Result<HANDLE> {
    unsafe {
        CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
    }
}

fn create_wake_event() -> windows::core::Result<HANDLE> {
    unsafe { CreateEventW(None, false, false, None) }
}

pub struct Win32EventLoop {
    wake_hwnd: HWND,
    timer: HANDLE,
    wake_event: HANDLE,
    wake_target: Arc<Mutex<Option<(usize, usize)>>>,
    dispatcher: Dispatcher,
}

impl Win32EventLoop {
    pub fn new(dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        Self::new_with(
            dispatcher,
            &mut create_wake_window,
            &mut create_high_res_timer,
            &mut create_wake_event,
        )
    }

    pub(crate) fn new_with(
        dispatcher: Dispatcher,
        make_hwnd: &mut dyn FnMut(HMODULE, &[u16]) -> windows::core::Result<HWND>,
        make_timer: &mut dyn FnMut() -> windows::core::Result<HANDLE>,
        make_event: &mut dyn FnMut() -> windows::core::Result<HANDLE>,
    ) -> Result<Self, PlatformError> {
        let init_err = |e: windows::core::Error| PlatformError::Init(e.to_string().into());
        let (hinst, cls) =
            init_dpi_and_class("KytrixWakeWindow", Default::default(), Some(wake_wnd_proc));
        let wake_hwnd = make_hwnd(hinst, &cls).map_err(init_err)?;
        let timer = make_timer().map_err(|e| {
            unsafe {
                let _ = DestroyWindow(wake_hwnd);
            }
            init_err(e)
        })?;
        let wake_event = make_event().map_err(|e| {
            unsafe {
                let _ = CloseHandle(timer);
                let _ = DestroyWindow(wake_hwnd);
            }
            init_err(e)
        })?;
        let wake_target = Arc::new(Mutex::new(Some((
            wake_hwnd.0 as usize,
            wake_event.0 as usize,
        ))));
        let wt = Arc::clone(&wake_target);
        dispatcher.attach_waker(Arc::new(move || {
            let guard = wt.lock();
            signal_wake(*guard);
        }));
        Ok(Self {
            wake_hwnd,
            timer,
            wake_event,
            wake_target,
            dispatcher,
        })
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    pub fn arm_high_res_timer_ms(&self, delay_ms: f64) {
        let due = clamp_timer_due_100ns(delay_ms);
        unsafe {
            let _ = SetWaitableTimer(self.timer, &due, 0, None, None, false);
        }
    }

    pub fn wait_for_compositor_clock(&self, timeout_ms: u32) -> u32 {
        let handles = [self.wake_event];
        unsafe { DCompositionWaitForCompositorClock(Some(&handles), timeout_ms) }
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

    pub fn wait_for_next_frame(&self, active: bool, timeout_ms: f64) {
        if active {
            let cap = timeout_ms.clamp(1.0, 20.0).round() as u32;
            let _ = self.wait_for_compositor_clock(cap);
        } else {
            self.wait_for_events(Some(timeout_ms));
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
        *self.wake_target.lock() = None;
        unsafe {
            let _ = DestroyWindow(self.wake_hwnd);
            let _ = CloseHandle(self.timer);
            let _ = CloseHandle(self.wake_event);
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

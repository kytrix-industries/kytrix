use std::sync::Arc;

use parking_lot::Mutex;
use windows::Win32::{
    Foundation::*, Graphics::DirectComposition::DCompositionWaitForCompositorClock,
    System::Threading::*,
};

use crate::{error::PlatformError, runtime::types::Dispatcher};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompositorWaitResult {
    CloseSignaled,
    CompositorTick,
    Timeout,
    Unavailable,
}

pub(crate) fn classify_compositor_wait(raw: u32) -> CompositorWaitResult {
    if raw == WAIT_OBJECT_0.0 {
        CompositorWaitResult::CloseSignaled
    } else if raw == WAIT_OBJECT_0.0 + 1 {
        CompositorWaitResult::CompositorTick
    } else if raw == WAIT_TIMEOUT.0 {
        CompositorWaitResult::Timeout
    } else {
        CompositorWaitResult::Unavailable
    }
}

pub(crate) fn clamp_timer_due_100ns(delay_ms: f64) -> i64 {
    let ms = if delay_ms.is_finite() {
        delay_ms.clamp(0.1, 60_000.0)
    } else {
        0.1
    };
    -((ms * 10_000.0).round() as i64).max(1)
}

pub(crate) fn compute_jit_sample_hold_ms(
    refresh_hz: f64,
    ewma_cpu_gpu_ms: f64,
    elapsed_since_vblank_ms: f64,
    in_modal: bool,
    will_reconfigure_resize: bool,
) -> f64 {
    if will_reconfigure_resize || !refresh_hz.is_finite() || refresh_hz <= 0.0 {
        return 0.0;
    }
    let period_ms = 1000.0 / refresh_hz.clamp(24.0, 500.0);
    let safety_margin_ms = if in_modal { 2.2 } else { 1.5 };
    let budget_ms = ewma_cpu_gpu_ms.max(0.4) + safety_margin_ms;
    let hold = period_ms - budget_ms - elapsed_since_vblank_ms.max(0.0);
    let max_ratio = if in_modal { 0.72 } else { 0.65 };
    if hold >= 0.5 {
        hold.min(period_ms * max_ratio)
    } else {
        0.0
    }
}

pub(crate) fn signal_wake_handle(ev_raw: usize) {
    if ev_raw != 0 {
        unsafe {
            let _ = SetEvent(HANDLE(ev_raw as *mut _));
        }
    }
}

pub(crate) struct EventHandleSlot {
    raw: Mutex<Option<usize>>,
}

impl EventHandleSlot {
    pub(crate) fn new(handle: HANDLE) -> Self {
        Self {
            raw: Mutex::new(Some(handle.0 as usize)),
        }
    }

    pub(crate) fn empty() -> Self {
        Self {
            raw: Mutex::new(None),
        }
    }

    pub(crate) fn signal(&self) {
        let guard = self.raw.lock();
        if let Some(ev) = *guard {
            signal_wake_handle(ev);
        }
    }

    pub(crate) fn reset(&self) {
        let guard = self.raw.lock();
        if let Some(ev) = *guard {
            unsafe {
                let _ = ResetEvent(HANDLE(ev as *mut _));
            }
        }
    }

    pub(crate) fn invalidate_and_close(&self) {
        let mut guard = self.raw.lock();
        if let Some(ev) = guard.take() {
            unsafe {
                let _ = CloseHandle(HANDLE(ev as *mut _));
            }
        }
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

pub(crate) fn create_event(manual_reset: bool) -> windows::core::Result<HANDLE> {
    unsafe { CreateEventW(None, manual_reset, false, None) }
}

pub struct Win32EventLoop {
    timer: HANDLE,
    wake_event: HANDLE,
    close_event: HANDLE,
    wake_slot: Arc<EventHandleSlot>,
    close_slot: Arc<EventHandleSlot>,
    dispatcher: Dispatcher,
}

impl Win32EventLoop {
    pub fn new(dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        Self::new_with(dispatcher, &mut create_high_res_timer, &mut create_event)
    }

    pub(crate) fn new_with(
        dispatcher: Dispatcher,
        make_timer: &mut dyn FnMut() -> windows::core::Result<HANDLE>,
        make_event: &mut dyn FnMut(bool) -> windows::core::Result<HANDLE>,
    ) -> Result<Self, PlatformError> {
        let init_err = |e: windows::core::Error| PlatformError::Init(e.to_string().into());
        let timer = make_timer().map_err(init_err)?;
        let wake_event = make_event(false).map_err(|e| {
            unsafe {
                let _ = CloseHandle(timer);
            }
            init_err(e)
        })?;
        let close_event = make_event(true).map_err(|e| {
            unsafe {
                let _ = CloseHandle(wake_event);
                let _ = CloseHandle(timer);
            }
            init_err(e)
        })?;
        let wake_slot = Arc::new(EventHandleSlot::new(wake_event));
        let close_slot = Arc::new(EventHandleSlot::new(close_event));
        let wt = Arc::clone(&wake_slot);
        dispatcher.attach_waker(Arc::new(move || {
            wt.signal();
        }));
        Ok(Self {
            timer,
            wake_event,
            close_event,
            wake_slot,
            close_slot,
            dispatcher,
        })
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    #[cfg(test)]
    pub fn wake_event_raw(&self) -> usize {
        self.wake_event.0 as usize
    }

    #[cfg(test)]
    pub fn close_event_raw(&self) -> usize {
        self.close_event.0 as usize
    }

    pub(crate) fn wake_slot(&self) -> Arc<EventHandleSlot> {
        Arc::clone(&self.wake_slot)
    }

    pub(crate) fn close_slot(&self) -> Arc<EventHandleSlot> {
        Arc::clone(&self.close_slot)
    }

    pub(crate) fn reset_wake(&self) {
        self.wake_slot.reset();
    }

    pub fn arm_high_res_timer_ms(&self, delay_ms: f64) {
        let due = clamp_timer_due_100ns(delay_ms);
        unsafe {
            let _ = SetWaitableTimer(self.timer, &due, 0, None, None, false);
        }
    }

    pub(crate) fn wait_for_compositor_clock(&self, timeout_ms: u32) -> CompositorWaitResult {
        let handles = [self.close_event];
        let raw = unsafe { DCompositionWaitForCompositorClock(Some(&handles), timeout_ms) };
        classify_compositor_wait(raw)
    }

    fn wait_for_timer_or_close(&self, timeout_ms: f64) {
        self.arm_high_res_timer_ms(timeout_ms);
        let handles = [self.close_event, self.timer];
        unsafe {
            let _ = WaitForMultipleObjectsEx(&handles, false, INFINITE, false);
        }
    }

    pub(crate) fn hold_high_res_ms(&self, hold_ms: f64) {
        if hold_ms >= 0.5 {
            self.wait_for_timer_or_close(hold_ms);
        }
    }

    pub fn wait_for_events(&self, timeout_ms: Option<f64>) {
        if let Some(ms) = timeout_ms {
            self.arm_high_res_timer_ms(ms);
            let handles = [self.wake_event, self.close_event, self.timer];
            unsafe {
                let _ = WaitForMultipleObjectsEx(&handles, false, INFINITE, false);
            }
        } else {
            let handles = [self.wake_event, self.close_event];
            unsafe {
                let _ = WaitForMultipleObjectsEx(&handles, false, INFINITE, false);
            }
        }
    }

    pub(crate) fn wait_for_next_frame_with(
        &self,
        active: bool,
        timeout_ms: f64,
        wait_clock: &mut dyn FnMut(u32) -> CompositorWaitResult,
    ) {
        if active {
            let fallback_ms = timeout_ms.clamp(1.0, 20.0);
            let clock_cap_ms = fallback_ms.max(25.0).round() as u32;
            if matches!(wait_clock(clock_cap_ms), CompositorWaitResult::Unavailable) {
                self.wait_for_timer_or_close(fallback_ms);
            }
        } else {
            self.wait_for_events(Some(timeout_ms));
        }
    }

    pub fn wait_for_next_frame(&self, active: bool, timeout_ms: f64) {
        self.wait_for_next_frame_with(active, timeout_ms, &mut |ms| {
            self.wait_for_compositor_clock(ms)
        });
    }

    pub fn drain_dispatcher(&self) {
        self.dispatcher.run_pending();
    }
}

impl Drop for Win32EventLoop {
    fn drop(&mut self) {
        self.dispatcher.detach_waker();
        self.wake_slot.invalidate_and_close();
        self.close_slot.invalidate_and_close();
        unsafe {
            let _ = CloseHandle(self.timer);
        }
    }
}

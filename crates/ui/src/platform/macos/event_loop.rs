use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEvent, NSEventMask};
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, CFRunLoopObserverContext,
    CFRunLoopRunResult, CFRunLoopSource, CFRunLoopSourceContext, kCFRunLoopCommonModes,
    kCFRunLoopDefaultMode,
};
use objc2_foundation::{MainThreadMarker, NSDate, NSDefaultRunLoopMode};
use parking_lot::Mutex;

use crate::{error::PlatformError, runtime::types::Dispatcher};

static ACTIVATION_POLICY_FN: Mutex<fn() -> NSApplicationActivationPolicy> =
    Mutex::new(default_activation_policy);

pub(crate) fn default_activation_policy() -> NSApplicationActivationPolicy {
    NSApplicationActivationPolicy::Regular
}

pub(crate) fn stealth_activation_policy() -> NSApplicationActivationPolicy {
    NSApplicationActivationPolicy::Accessory
}

pub(crate) fn replace_activation_policy(
    f: fn() -> NSApplicationActivationPolicy,
) -> fn() -> NSApplicationActivationPolicy {
    std::mem::replace(&mut *ACTIVATION_POLICY_FN.lock(), f)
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

pub(crate) fn compute_elapsed_from_target_presentation_ms(
    refresh_hz: f64,
    target_presentation_s: Option<f64>,
    now_ca_s: f64,
    fallback_elapsed_ms: f64,
) -> f64 {
    let Some(target_s) = target_presentation_s else {
        return fallback_elapsed_ms.max(0.0);
    };
    let period_ms = 1000.0 / refresh_hz.clamp(24.0, 500.0);
    let remaining_ms = (target_s - now_ca_s) * 1000.0;
    (period_ms - remaining_ms).max(0.0)
}

struct WakeTarget {
    source: CFRetained<CFRunLoopSource>,
    run_loop: CFRetained<CFRunLoop>,
    woken: Arc<AtomicBool>,
}

unsafe impl Send for WakeTarget {}
unsafe impl Sync for WakeTarget {}

pub(crate) unsafe extern "C-unwind" fn noop_wake_perform(_info: *mut c_void) {}

struct ModalStepBridge {
    in_modal: Arc<AtomicBool>,
    callback: *mut dyn FnMut(),
    reentered: AtomicBool,
}

unsafe extern "C-unwind" fn modal_observer_callout(
    _observer: *mut CFRunLoopObserver,
    _activity: CFRunLoopActivity,
    info: *mut c_void,
) {
    if info.is_null() {
        return;
    }
    let slot = unsafe { &*(info as *const Option<ModalStepBridge>) };
    let Some(bridge) = slot.as_ref() else {
        return;
    };
    if !bridge.in_modal.load(Ordering::Acquire) || bridge.reentered.swap(true, Ordering::AcqRel) {
        return;
    }
    unsafe {
        (*bridge.callback)();
    }
    bridge.reentered.store(false, Ordering::Release);
}

pub(crate) unsafe fn call_modal_observer_raw(info: *mut c_void) {
    unsafe {
        modal_observer_callout(std::ptr::null_mut(), CFRunLoopActivity::BeforeWaiting, info);
    }
}

pub(crate) struct ModalObserverGuard<'a> {
    run_loop: &'a CFRunLoop,
    observer: CFRetained<CFRunLoopObserver>,
    slot: Box<Option<ModalStepBridge>>,
}

impl<'a> ModalObserverGuard<'a> {
    pub(crate) fn enter_with(
        run_loop: &'a CFRunLoop,
        in_modal: Arc<AtomicBool>,
        callback: *mut dyn FnMut(),
        make_observer: &mut dyn FnMut(
            &mut CFRunLoopObserverContext,
        ) -> Option<CFRetained<CFRunLoopObserver>>,
    ) -> Option<Self> {
        let mut slot = Box::new(Some(ModalStepBridge {
            in_modal,
            callback,
            reentered: AtomicBool::new(false),
        }));
        let mut ctx = CFRunLoopObserverContext {
            version: 0,
            info: (&mut *slot as *mut Option<ModalStepBridge>).cast(),
            retain: None,
            release: None,
            copyDescription: None,
        };
        let observer = make_observer(&mut ctx)?;
        run_loop.add_observer(Some(&observer), unsafe { kCFRunLoopCommonModes });
        Some(Self {
            run_loop,
            observer,
            slot,
        })
    }

    pub(crate) fn enter(
        run_loop: &'a CFRunLoop,
        in_modal: Arc<AtomicBool>,
        callback: *mut dyn FnMut(),
    ) -> Option<Self> {
        Self::enter_with(run_loop, in_modal, callback, &mut default_modal_observer)
    }

    pub(crate) fn slot_ptr(&self) -> *mut c_void {
        (&*self.slot as *const Option<ModalStepBridge>)
            .cast_mut()
            .cast()
    }

    pub(crate) fn deactivate(&mut self) {
        if self.slot.take().is_some() {
            self.run_loop
                .remove_observer(Some(&self.observer), unsafe { kCFRunLoopCommonModes });
            self.observer.invalidate();
        }
    }
}

impl Drop for ModalObserverGuard<'_> {
    fn drop(&mut self) {
        self.deactivate();
    }
}

pub(crate) fn acquire_main_run_loop_with(
    get_main: &mut dyn FnMut() -> Option<CFRetained<CFRunLoop>>,
    get_current: &mut dyn FnMut() -> Option<CFRetained<CFRunLoop>>,
) -> Option<CFRetained<CFRunLoop>> {
    get_main().or_else(get_current)
}

fn default_main_run_loop() -> Option<CFRetained<CFRunLoop>> {
    acquire_main_run_loop_with(&mut CFRunLoop::main, &mut CFRunLoop::current)
}

pub(crate) fn default_wake_source(
    ctx: &mut CFRunLoopSourceContext,
) -> Option<CFRetained<CFRunLoopSource>> {
    unsafe { CFRunLoopSource::new(None, 0, ctx) }
}

pub(crate) fn default_next_event(app: &NSApplication) -> Option<Retained<NSEvent>> {
    let past = NSDate::distantPast();
    unsafe {
        app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&past),
            NSDefaultRunLoopMode,
            true,
        )
    }
}

pub(crate) fn default_modal_observer(
    ctx: &mut CFRunLoopObserverContext,
) -> Option<CFRetained<CFRunLoopObserver>> {
    unsafe {
        CFRunLoopObserver::new(
            None,
            CFRunLoopActivity::BeforeWaiting.0,
            true,
            0,
            Some(modal_observer_callout),
            ctx,
        )
    }
}

pub(crate) fn default_dispatch_event(
    app: &NSApplication,
    ev: &NSEvent,
    _guard: Option<&ModalObserverGuard<'_>>,
) {
    app.sendEvent(ev);
}

pub(crate) fn default_run_loop_mode(secs: f64) -> CFRunLoopRunResult {
    CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, secs, true)
}

pub(crate) fn run_loop_until_with(
    deadline: Instant,
    should_stop: &dyn Fn() -> bool,
    now: &mut dyn FnMut() -> Instant,
    run_mode: &mut dyn FnMut(f64) -> CFRunLoopRunResult,
) {
    while !should_stop() {
        let rem = deadline.saturating_duration_since(now());
        if rem.is_zero() {
            break;
        }
        let res = run_mode(rem.as_secs_f64());
        if run_loop_result_timed_out(res) {
            break;
        }
    }
}

pub struct MacOsEventLoop {
    app: Retained<NSApplication>,
    dispatcher: Dispatcher,
    woken: Arc<AtomicBool>,
    wake_source: CFRetained<CFRunLoopSource>,
    main_run_loop: CFRetained<CFRunLoop>,
}

impl MacOsEventLoop {
    pub(crate) fn new_with(
        dispatcher: Dispatcher,
        acquire_run_loop: &mut dyn FnMut() -> Option<CFRetained<CFRunLoop>>,
        create_wake_source: &mut dyn FnMut(
            &mut CFRunLoopSourceContext,
        ) -> Option<CFRetained<CFRunLoopSource>>,
    ) -> Result<Self, PlatformError> {
        MainThreadMarker::new()
            .ok_or_else(|| PlatformError::Init("macOS event loop requires main thread".into()))
            .and_then(|mtm| {
                let app = NSApplication::sharedApplication(mtm);
                app.setActivationPolicy((*ACTIVATION_POLICY_FN.lock())());
                app.finishLaunching();
                let main_run_loop = acquire_run_loop()
                    .ok_or_else(|| PlatformError::Init("failed to acquire CFRunLoop".into()))?;
                let mut src_ctx = CFRunLoopSourceContext {
                    version: 0,
                    info: std::ptr::null_mut(),
                    retain: None,
                    release: None,
                    copyDescription: None,
                    equal: None,
                    hash: None,
                    schedule: None,
                    cancel: None,
                    perform: Some(noop_wake_perform),
                };
                let wake_source = create_wake_source(&mut src_ctx).ok_or_else(|| {
                    PlatformError::Init("failed to create CFRunLoopSource".into())
                })?;
                main_run_loop.add_source(Some(&wake_source), unsafe { kCFRunLoopCommonModes });
                let woken = Arc::new(AtomicBool::new(false));
                let target = Arc::new(WakeTarget {
                    source: wake_source.clone(),
                    run_loop: main_run_loop.clone(),
                    woken: Arc::clone(&woken),
                });
                dispatcher.attach_waker(Arc::new(move || {
                    target.woken.store(true, Ordering::SeqCst);
                    target.source.signal();
                    target.run_loop.wake_up();
                }));
                Ok(Self {
                    app,
                    dispatcher,
                    woken,
                    wake_source,
                    main_run_loop,
                })
            })
    }

    pub fn new(dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        Self::new_with(
            dispatcher,
            &mut default_main_run_loop,
            &mut default_wake_source,
        )
    }

    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    pub(crate) fn woken_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.woken)
    }

    pub fn pump_events(&self, on_event: &mut dyn FnMut(&NSEvent) -> bool) -> bool {
        self.woken.store(false, Ordering::SeqCst);
        while let Some(ev) = default_next_event(&self.app) {
            if !on_event(&ev) {
                self.app.sendEvent(&ev);
            }
        }
        self.dispatcher.run_pending();
        true
    }

    pub(crate) fn pump_events_with_modal_with<W>(
        &self,
        window: &mut W,
        in_modal: Arc<AtomicBool>,
        on_event: &mut dyn FnMut(&mut W, &NSEvent) -> bool,
        on_modal_step: &mut dyn FnMut(&mut W),
        next_event: &mut dyn FnMut(&NSApplication) -> Option<Retained<NSEvent>>,
        make_observer: &mut dyn FnMut(
            &mut CFRunLoopObserverContext,
        ) -> Option<CFRetained<CFRunLoopObserver>>,
        dispatch_event: &mut dyn FnMut(&NSApplication, &NSEvent, Option<&ModalObserverGuard<'_>>),
    ) -> bool {
        self.woken.store(false, Ordering::SeqCst);
        while let Some(ev) = next_event(&self.app) {
            if !on_event(window, &ev) {
                let win_ptr: *mut W = window;
                let mut step_closure = || {
                    let w = unsafe { &mut *win_ptr };
                    on_modal_step(w);
                };
                let cb_ptr: *mut (dyn FnMut() + '_) = &mut step_closure;
                let erased: *mut (dyn FnMut() + 'static) = unsafe { std::mem::transmute(cb_ptr) };
                let guard = ModalObserverGuard::enter_with(
                    &self.main_run_loop,
                    Arc::clone(&in_modal),
                    erased,
                    make_observer,
                );
                dispatch_event(&self.app, &ev, guard.as_ref());
            }
        }
        self.dispatcher.run_pending();
        true
    }

    pub(crate) fn pump_events_with_modal<W>(
        &self,
        window: &mut W,
        in_modal: Arc<AtomicBool>,
        on_event: &mut dyn FnMut(&mut W, &NSEvent) -> bool,
        on_modal_step: &mut dyn FnMut(&mut W),
    ) -> bool {
        self.pump_events_with_modal_with(
            window,
            in_modal,
            on_event,
            on_modal_step,
            &mut default_next_event,
            &mut default_modal_observer,
            &mut default_dispatch_event,
        )
    }

    pub(crate) fn wait_for_next_frame_with_ops(
        &self,
        active: bool,
        timeout_ms: f64,
        has_drawable: &dyn Fn() -> bool,
        is_closed: &dyn Fn() -> bool,
        set_link_paused: &dyn Fn(bool),
        now: &mut dyn FnMut() -> Instant,
        run_mode: &mut dyn FnMut(f64) -> CFRunLoopRunResult,
    ) {
        if !active {
            set_link_paused(true);
            if self.woken.swap(false, Ordering::SeqCst)
                || self.dispatcher.has_pending()
                || is_closed()
            {
                return;
            }
            let secs = timeout_ms.clamp(1.0, 250.0) / 1000.0;
            let _ = run_mode(secs);
            return;
        }

        set_link_paused(false);
        let bounded_ms = timeout_ms.clamp(1.0, 42.0);
        let deadline = now() + Duration::from_secs_f64(bounded_ms / 1000.0);
        run_loop_until_with(
            deadline,
            &|| {
                has_drawable()
                    || is_closed()
                    || self.dispatcher.has_pending()
                    || self.woken.load(Ordering::SeqCst)
            },
            now,
            run_mode,
        );
        self.woken.store(false, Ordering::SeqCst);
    }

    pub fn wait_for_next_frame_with(
        &self,
        active: bool,
        timeout_ms: f64,
        has_drawable: &dyn Fn() -> bool,
        is_closed: &dyn Fn() -> bool,
        set_link_paused: &dyn Fn(bool),
    ) {
        self.wait_for_next_frame_with_ops(
            active,
            timeout_ms,
            has_drawable,
            is_closed,
            set_link_paused,
            &mut Instant::now,
            &mut default_run_loop_mode,
        );
    }
}

impl Drop for MacOsEventLoop {
    fn drop(&mut self) {
        self.dispatcher.detach_waker();
        self.main_run_loop
            .remove_source(Some(&self.wake_source), unsafe { kCFRunLoopCommonModes });
        self.wake_source.invalidate();
    }
}

pub(crate) fn hold_run_loop_ms(
    hold_ms: f64,
    dispatcher: &Dispatcher,
    woken: &AtomicBool,
    is_closed: &dyn Fn() -> bool,
) {
    if hold_ms < 0.5 || is_closed() || dispatcher.has_pending() {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs_f64(hold_ms.clamp(0.5, 42.0) / 1000.0);
    run_loop_until_with(
        deadline,
        &|| is_closed() || dispatcher.has_pending() || woken.load(Ordering::SeqCst),
        &mut Instant::now,
        &mut default_run_loop_mode,
    );
}

pub(crate) fn run_loop_result_timed_out(res: CFRunLoopRunResult) -> bool {
    matches!(
        res,
        CFRunLoopRunResult::TimedOut | CFRunLoopRunResult::Finished
    )
}

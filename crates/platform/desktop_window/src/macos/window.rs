use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    ptr::NonNull,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::Instant,
};

use accesskit::ActionRequest;
use objc2::{
    AnyThread, DefinedClass, MainThreadOnly, define_class,
    rc::{Retained, Weak},
    runtime::{AnyObject, ProtocolObject},
    sel,
};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSApplication, NSBackingStoreType, NSEvent, NSEventPhase, NSEventType, NSScreen,
    NSTextInputContext, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindow, NSWindowButton,
    NSWindowDelegate, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CFRunLoopObserver, CFRunLoopObserverContext, CGSize};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSDictionary, NSDistributedNotificationCenter, NSInteger,
    NSKeyValueChangeKey, NSKeyValueObservingOptions, NSNotification, NSObject,
    NSObjectNSKeyValueObserverRegistration, NSObjectProtocol, NSPoint, NSRect, NSRunLoop,
    NSRunLoopCommonModes, NSSize, NSString, ns_string,
};
use objc2_quartz_core::{
    CACurrentMediaTime, CAFrameRateRange, CALayer, CAMetalDisplayLink, CAMetalDisplayLinkDelegate,
    CAMetalDisplayLinkUpdate, CAMetalDrawable, CAMetalLayer,
};
use parking_lot::Mutex;
use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{
    a11y::{MacOsA11yAdapter, raise_events},
    chrome::{
        MACOS_TITLEBAR_HEIGHT, configure_window_chrome, flip_cocoa_y, is_in_drag_region,
        measure_window_traffic_light_inset_left, measure_window_traffic_light_min_x,
        position_window_traffic_lights, update_window_background,
    },
    cursor::MacOsCursorBank,
    event_loop::{
        MacOsEventLoop, ModalObserverGuard, compute_elapsed_from_target_presentation_ms,
        compute_jit_sample_hold_ms, default_dispatch_event, default_modal_observer,
        default_next_event, hold_run_loop_ms,
    },
    ime::{
        KytrixView, MacOsImeAction, MacOsImeState, MacOsViewIvars, PendingTitlebarDrag,
        create_kytrix_view, is_system_menu_equivalent, record_command_held_key,
        release_command_held_keys, should_bypass_interpret_key_events, translate_macos_keycode,
        translate_macos_modifiers,
    },
};
use crate::{
    error::WindowError,
    scroll::normalize_macos_wheel,
    types::{
        A11ySyncCallbacks, Appearance, ChromeLayout, CursorKind, CursorRasterizer, Dispatcher,
        EditorImeSnapshot, KeyCode, KeyState, MacOsSurfaceHandle, Modifiers, PointF, PointerButton,
        RawDrawableTakeFn, ScrollPhase, SizeF, WindowConfig, WindowEvent, normalize_scale,
    },
};

pub struct QueuedMetalDrawable {
    pub drawable: Retained<ProtocolObject<dyn CAMetalDrawable>>,
    pub target_presentation_s: f64,
}

unsafe impl Send for QueuedMetalDrawable {}
unsafe impl Sync for QueuedMetalDrawable {}

pub struct DisplayLinkDrawableSlot {
    attached: Arc<AtomicBool>,
    inner: Mutex<Option<QueuedMetalDrawable>>,
}

impl DisplayLinkDrawableSlot {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            attached: Arc::new(AtomicBool::new(false)),
            inner: Mutex::new(None),
        })
    }

    pub fn attached_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.attached)
    }

    pub fn set_attached(&self, attached: bool) {
        self.attached.store(attached, Ordering::Release);
    }

    pub fn is_attached(&self) -> bool {
        self.attached.load(Ordering::Acquire)
    }

    pub fn store(
        &self,
        drawable: Retained<ProtocolObject<dyn CAMetalDrawable>>,
        target_presentation_s: f64,
    ) {
        *self.inner.lock() = Some(QueuedMetalDrawable {
            drawable,
            target_presentation_s,
        });
    }

    pub fn take(&self) -> Option<QueuedMetalDrawable> {
        self.inner.lock().take()
    }

    pub fn take_raw(&self) -> Option<(NonNull<c_void>, f64)> {
        let queued = self.take()?;
        let ptr = Retained::into_raw(queued.drawable).cast::<c_void>();
        NonNull::new(ptr).map(|nn| (nn, queued.target_presentation_s))
    }

    pub fn clear(&self) {
        *self.inner.lock() = None;
    }

    pub fn has_pending(&self) -> bool {
        self.inner.lock().is_some()
    }

    pub fn target_presentation_s(&self) -> Option<f64> {
        self.inner.lock().as_ref().map(|d| d.target_presentation_s)
    }
}

pub(crate) fn translate_scroll_phase(phase: NSEventPhase, momentum: NSEventPhase) -> ScrollPhase {
    if momentum != NSEventPhase::None {
        ScrollPhase::Momentum
    } else if phase == NSEventPhase::Began {
        ScrollPhase::Begin
    } else if phase == NSEventPhase::Ended || phase == NSEventPhase::Cancelled {
        ScrollPhase::End
    } else {
        ScrollPhase::Update
    }
}

pub(crate) fn translate_other_mouse_button(button_number: isize) -> (PointerButton, u8) {
    match button_number {
        0 | 2 => (PointerButton::Middle, 1 << 2),
        3 => (PointerButton::Back, 1 << 3),
        4 => (PointerButton::Forward, 1 << 4),
        n => {
            let clamped = n.clamp(0, i32::from(u16::MAX) as isize) as u16;
            let bit = 1u8 << (n.clamp(5, 7) as u32);
            (PointerButton::Other(clamped), bit)
        }
    }
}

pub(crate) fn diff_modifier_flags(
    prev: Modifiers,
    next: Modifiers,
    key_code: u16,
) -> SmallVec<[(KeyCode, KeyState); 4]> {
    let mut out = SmallVec::new();
    let translated = translate_macos_keycode(key_code);
    let pairs = [
        (
            Modifiers::SHIFT,
            if matches!(translated, KeyCode::ShiftRight) {
                KeyCode::ShiftRight
            } else {
                KeyCode::ShiftLeft
            },
        ),
        (
            Modifiers::CTRL,
            if matches!(translated, KeyCode::ControlRight) {
                KeyCode::ControlRight
            } else {
                KeyCode::ControlLeft
            },
        ),
        (
            Modifiers::ALT,
            if matches!(translated, KeyCode::AltRight) {
                KeyCode::AltRight
            } else {
                KeyCode::AltLeft
            },
        ),
        (
            Modifiers::META,
            if matches!(translated, KeyCode::MetaRight) {
                KeyCode::MetaRight
            } else {
                KeyCode::MetaLeft
            },
        ),
    ];
    for (flag, code) in pairs {
        let was = prev.contains(flag);
        let is = next.contains(flag);
        if was != is {
            out.push((code, if is { KeyState::Down } else { KeyState::Up }));
        }
    }
    out
}

pub(crate) fn is_system_dark_mode() -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return true;
    };
    let app = NSApplication::sharedApplication(mtm);
    let appearance = app.effectiveAppearance();
    unsafe {
        let names = NSArray::from_slice(&[NSAppearanceNameDarkAqua, NSAppearanceNameAqua]);
        appearance
            .bestMatchFromAppearancesWithNames(&names)
            .is_some_and(|matched| &*matched == NSAppearanceNameDarkAqua)
    }
}

static WINDOW_ORIGIN_FN: Mutex<fn() -> NSPoint> =
    Mutex::new(super::window_ffi::default_window_origin);
static POST_CREATE_FN: Mutex<fn(&NSWindow)> = Mutex::new(super::window_ffi::noop_post_create);
static REVEAL_WINDOW_FN: Mutex<fn(&NSWindow)> = Mutex::new(super::window_ffi::real_reveal_window);

pub(crate) fn stealth_window_origin() -> NSPoint {
    NSPoint::new(-20000.0, -20000.0)
}

pub(crate) fn replace_window_origin(f: fn() -> NSPoint) -> fn() -> NSPoint {
    std::mem::replace(&mut *WINDOW_ORIGIN_FN.lock(), f)
}

pub(crate) fn stealth_post_create(window: &NSWindow) {
    window.setAlphaValue(0.0);
    window.setIgnoresMouseEvents(true);
}

pub(crate) fn replace_post_create(f: fn(&NSWindow)) -> fn(&NSWindow) {
    std::mem::replace(&mut *POST_CREATE_FN.lock(), f)
}

pub(crate) fn noop_reveal_window(_window: &NSWindow) {}

pub(crate) fn replace_reveal_window(f: fn(&NSWindow)) -> fn(&NSWindow) {
    std::mem::replace(&mut *REVEAL_WINDOW_FN.lock(), f)
}

pub(crate) fn reveal_window(window: &NSWindow) {
    let f = *REVEAL_WINDOW_FN.lock();
    f(window);
}

pub(crate) struct KytrixWindowIvars {
    traffic_light_titlebar_height: Cell<f64>,
    native_traffic_light_min_x: Cell<f64>,
    repositioning: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = KytrixWindowIvars]
    pub(crate) struct KytrixWindow;

    impl KytrixWindow {
        #[unsafe(method(setTitle:))]
        fn set_title_override(&self, title: &NSString) {
            unsafe {
                let _: () = objc2::msg_send![super(self), setTitle: title];
            }
            sync_kytrix_window_traffic_lights(self);
        }

        #[unsafe(method(setAppearance:))]
        fn set_appearance_override(&self, appearance: Option<&NSAppearance>) {
            unsafe {
                let _: () = objc2::msg_send![super(self), setAppearance: appearance];
            }
            sync_kytrix_window_traffic_lights(self);
        }

        #[unsafe(method(setFrame:display:))]
        fn set_frame_display_override(&self, frame_rect: NSRect, flag: bool) {
            unsafe {
                let _: () = objc2::msg_send![super(self), setFrame: frame_rect, display: flag];
            }
            sync_kytrix_window_traffic_lights(self);
        }

        #[unsafe(method(setFrame:display:animate:))]
        fn set_frame_display_animate_override(
            &self,
            frame_rect: NSRect,
            display_flag: bool,
            animate_flag: bool,
        ) {
            unsafe {
                let _: () = objc2::msg_send![
                    super(self),
                    setFrame: frame_rect,
                    display: display_flag,
                    animate: animate_flag
                ];
            }
            sync_kytrix_window_traffic_lights(self);
        }

        #[unsafe(method(layoutIfNeeded))]
        fn layout_if_needed_override(&self) {
            unsafe {
                let _: () = objc2::msg_send![super(self), layoutIfNeeded];
            }
            sync_kytrix_window_traffic_lights(self);
        }

        #[unsafe(method(orderWindow:relativeTo:))]
        fn order_window_override(&self, place: NSWindowOrderingMode, other_win: NSInteger) {
            unsafe {
                let _: () =
                    objc2::msg_send![super(self), orderWindow: place, relativeTo: other_win];
            }
            sync_kytrix_window_traffic_lights(self);
        }

        #[unsafe(method(update))]
        fn update_override(&self) {
            unsafe {
                let _: () = objc2::msg_send![super(self), update];
            }
            sync_kytrix_window_traffic_lights(self);
        }
    }
);

pub(crate) fn sync_kytrix_window_traffic_lights(window: &KytrixWindow) {
    let ivars = window.ivars();
    if ivars.repositioning.replace(true) {
        return;
    }
    let _ = position_window_traffic_lights(
        window,
        ivars.traffic_light_titlebar_height.get(),
        ivars.native_traffic_light_min_x.get(),
    );
    ivars.repositioning.set(false);
}

pub(crate) fn set_kytrix_window_titlebar_height(window: &KytrixWindow, height: f64) {
    window.ivars().traffic_light_titlebar_height.set(height);
    sync_kytrix_window_traffic_lights(window);
}

fn create_kytrix_window(
    mtm: MainThreadMarker,
    rect: NSRect,
    mask: NSWindowStyleMask,
) -> Retained<KytrixWindow> {
    let alloc = mtm.alloc::<KytrixWindow>().set_ivars(KytrixWindowIvars {
        traffic_light_titlebar_height: Cell::new(0.0),
        native_traffic_light_min_x: Cell::new(0.0),
        repositioning: Cell::new(false),
    });
    let window: Retained<KytrixWindow> = unsafe {
        objc2::msg_send![
            super(alloc),
            initWithContentRect: rect,
            styleMask: mask,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    unsafe {
        window.setReleasedWhenClosed(false);
    }
    window
}

pub(crate) fn sync_weak_window_traffic_lights(weak_window: &Weak<KytrixWindow>) {
    if let Some(win) = weak_window.load() {
        sync_kytrix_window_traffic_lights(&win);
    }
}

struct DisplayLinkDelegateIvars {
    slot: Arc<DisplayLinkDrawableSlot>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = DisplayLinkDelegateIvars]
    struct KytrixDisplayLinkDelegate;

    unsafe impl NSObjectProtocol for KytrixDisplayLinkDelegate {}

    unsafe impl CAMetalDisplayLinkDelegate for KytrixDisplayLinkDelegate {
        #[unsafe(method(metalDisplayLink:needsUpdate:))]
        fn metal_display_link_needs_update(
            &self,
            _link: &CAMetalDisplayLink,
            update: &CAMetalDisplayLinkUpdate,
        ) {
            self.ivars()
                .slot
                .store(update.drawable(), update.targetPresentationTimestamp());
        }
    }
);

fn create_display_link_delegate(
    slot: Arc<DisplayLinkDrawableSlot>,
) -> Retained<KytrixDisplayLinkDelegate> {
    let alloc = KytrixDisplayLinkDelegate::alloc().set_ivars(DisplayLinkDelegateIvars { slot });
    unsafe { objc2::msg_send![super(alloc), init] }
}

pub(crate) fn refresh_rate_from_hz(hz: f64) -> f64 {
    if hz.is_finite() {
        hz.clamp(24.0, 240.0)
    } else {
        60.0
    }
}

pub(crate) fn appearance_from_dark(dark: bool) -> Appearance {
    if dark {
        Appearance::Dark
    } else {
        Appearance::Light
    }
}

fn default_interpret_key_events(view: &KytrixView, ev: &NSEvent) {
    view.interpretKeyEvents(&NSArray::from_slice(&[ev]));
}

pub(crate) struct MacOsWindowShared {
    pending_inputs: Mutex<Vec<WindowEvent>>,
    close_requested: AtomicBool,
    in_modal_loop: Arc<AtomicBool>,
    minimized: AtomicBool,
    maximized: AtomicBool,
    focused: AtomicBool,
    pending_geometry: Mutex<Option<(SizeF, f32)>>,
    refresh_rate_bits: AtomicU64,
    scale_bits: AtomicU32,
    window_size: Arc<Mutex<SizeF>>,
    cursor_state: Arc<Mutex<(CursorKind, f32)>>,
    cursor_bank: Rc<RefCell<MacOsCursorBank>>,
    pressed_buttons: Mutex<u8>,
    pointer_captured: AtomicBool,
    command_held_keys: Arc<Mutex<Vec<KeyCode>>>,
    last_appearance: Arc<Mutex<Option<Appearance>>>,
    ime: Arc<Mutex<MacOsImeState>>,
    display_link: RefCell<Option<Retained<CAMetalDisplayLink>>>,
}

impl MacOsWindowShared {
    fn refresh_rate_hz(&self) -> f64 {
        f64::from_bits(self.refresh_rate_bits.load(Ordering::Acquire))
    }

    fn update_refresh_rate(&self, hz: f64) {
        let valid = refresh_rate_from_hz(hz);
        self.refresh_rate_bits
            .store(valid.to_bits(), Ordering::Release);
        if let Some(link) = self.display_link.borrow().as_ref() {
            let hz_f32 = valid as f32;
            link.setPreferredFrameRateRange(CAFrameRateRange::new(24.0, hz_f32, hz_f32));
        }
    }

    fn push_appearance_if_changed(&self, dark: bool) {
        let next = appearance_from_dark(dark);
        let mut last = self.last_appearance.lock();
        if *last != Some(next) {
            *last = Some(next);
            self.pending_inputs
                .lock()
                .push(WindowEvent::AppearanceChanged(next));
        }
    }
}

struct WindowDelegateIvars {
    shared: Rc<MacOsWindowShared>,
    weak_view: Weak<KytrixView>,
    weak_window: Weak<KytrixWindow>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = WindowDelegateIvars]
    struct KytrixWindowDelegate;

    unsafe impl NSObjectProtocol for KytrixWindowDelegate {}

    unsafe impl NSWindowDelegate for KytrixWindowDelegate {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _sender: &NSWindow) -> bool {
            let s = &self.ivars().shared;
            s.close_requested.store(true, Ordering::Release);
            s.pending_inputs.lock().push(WindowEvent::CloseRequested);
            false
        }

        #[unsafe(method(windowWillStartLiveResize:))]
        fn window_will_start_live_resize(&self, _notification: &NSNotification) {
            let s = &self.ivars().shared;
            s.in_modal_loop.store(true, Ordering::Release);
            if let Some(link) = s.display_link.borrow().as_ref() {
                link.setPaused(false);
            }
        }

        #[unsafe(method(windowDidEndLiveResize:))]
        fn window_did_end_live_resize(&self, _notification: &NSNotification) {
            self.ivars()
                .shared
                .in_modal_loop
                .store(false, Ordering::Release);
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, notification: &NSNotification) {
            let Some(win) = notification
                .object()
                .and_then(|o| o.downcast::<NSWindow>().ok())
            else {
                return;
            };
            let size = window_content_logical_size(&win);
            let scale = normalize_scale(win.backingScaleFactor() as f32);
            let s = &self.ivars().shared;
            *s.window_size.lock() = size;
            s.scale_bits.store(scale.to_bits(), Ordering::Release);
            s.maximized.store(win.isZoomed(), Ordering::Release);
            *s.pending_geometry.lock() = Some((size, scale));
            s.pending_inputs
                .lock()
                .push(WindowEvent::WindowResized { size, scale });
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }

        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn window_did_change_backing_properties(&self, notification: &NSNotification) {
            let Some(win) = notification
                .object()
                .and_then(|o| o.downcast::<NSWindow>().ok())
            else {
                return;
            };
            let size = window_content_logical_size(&win);
            let scale = normalize_scale(win.backingScaleFactor() as f32);
            let s = &self.ivars().shared;
            *s.window_size.lock() = size;
            let prev_scale = f32::from_bits(s.scale_bits.swap(scale.to_bits(), Ordering::AcqRel));
            *s.pending_geometry.lock() = Some((size, scale));
            let cur_cursor = {
                let mut cs = s.cursor_state.lock();
                cs.1 = scale;
                cs.0
            };
            if (prev_scale - scale).abs() > f32::EPSILON {
                if let Some(view) = self.ivars().weak_view.load()
                    && let Some(layer) = view.layer()
                {
                    layer.setContentsScale(f64::from(scale.max(1.0)));
                }
                s.cursor_bank.borrow_mut().apply(cur_cursor, scale);
                s.pending_inputs
                    .lock()
                    .push(WindowEvent::WindowScaleChanged { scale });
            }
            s.pending_inputs
                .lock()
                .push(WindowEvent::WindowResized { size, scale });
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }

        #[unsafe(method(windowDidChangeScreen:))]
        fn window_did_change_screen(&self, notification: &NSNotification) {
            let Some(win) = notification
                .object()
                .and_then(|o| o.downcast::<NSWindow>().ok())
            else {
                return;
            };
            let hz = window_refresh_rate_hz(&win);
            self.ivars().shared.update_refresh_rate(hz);
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }

        #[unsafe(method(windowDidMiniaturize:))]
        fn window_did_miniaturize(&self, _notification: &NSNotification) {
            self.ivars().shared.minimized.store(true, Ordering::Release);
        }

        #[unsafe(method(windowDidDeminiaturize:))]
        fn window_did_deminiaturize(&self, _notification: &NSNotification) {
            self.ivars()
                .shared
                .minimized
                .store(false, Ordering::Release);
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }

        #[unsafe(method(windowDidEnterFullScreen:))]
        fn window_did_enter_full_screen(&self, notification: &NSNotification) {
            let s = &self.ivars().shared;
            s.maximized.store(true, Ordering::Release);
            if let Some(win) = notification
                .object()
                .and_then(|o| o.downcast::<NSWindow>().ok())
            {
                let size = window_content_logical_size(&win);
                let scale = normalize_scale(win.backingScaleFactor() as f32);
                *s.window_size.lock() = size;
                *s.pending_geometry.lock() = Some((size, scale));
                s.pending_inputs
                    .lock()
                    .push(WindowEvent::WindowResized { size, scale });
            }
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn window_did_exit_full_screen(&self, notification: &NSNotification) {
            let s = &self.ivars().shared;
            if let Some(win) = notification
                .object()
                .and_then(|o| o.downcast::<NSWindow>().ok())
            {
                s.maximized.store(win.isZoomed(), Ordering::Release);
                let size = window_content_logical_size(&win);
                let scale = normalize_scale(win.backingScaleFactor() as f32);
                *s.window_size.lock() = size;
                *s.pending_geometry.lock() = Some((size, scale));
                s.pending_inputs
                    .lock()
                    .push(WindowEvent::WindowResized { size, scale });
            } else {
                s.maximized.store(false, Ordering::Release);
            }
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            let s = &self.ivars().shared;
            s.focused.store(true, Ordering::Release);
            let pending = if let Some(view) = self.ivars().weak_view.load() {
                let mut guard = view.ivars().a11y.borrow_mut();
                guard.as_mut().and_then(|a11y| a11y.update_view_focus(true))
            } else {
                None
            };
            raise_events(pending);
            s.pending_inputs
                .lock()
                .push(WindowEvent::WindowFocusChanged { focused: true });
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            let s = &self.ivars().shared;
            s.focused.store(false, Ordering::Release);
            *s.pressed_buttons.lock() = 0;
            let view = self.ivars().weak_view.load();
            let pending_actions = view
                .as_ref()
                .map(|v| std::mem::take(&mut *v.ivars().ime_actions.lock()))
                .unwrap_or_default();
            let mut inputs = s.pending_inputs.lock();
            if s.pointer_captured.swap(false, Ordering::AcqRel) {
                inputs.push(WindowEvent::PointerCancel);
            }
            {
                let mut ime = s.ime.lock();
                for action in pending_actions {
                    inputs.push(ime.apply_action(action));
                }
                if let Some(ev) = ime.discard_marked_text() {
                    inputs.push(WindowEvent::Ime(ev));
                }
            }
            release_command_held_keys(
                &mut s.command_held_keys.lock(),
                Modifiers::empty(),
                &mut inputs,
            );
            inputs.push(WindowEvent::WindowFocusChanged { focused: false });
            drop(inputs);
            let pending = if let Some(view) = view {
                if let Some(ctx) = view.inputContext() {
                    ctx.discardMarkedText();
                    view.ivars().ime_actions.lock().clear();
                }
                let mut guard = view.ivars().a11y.borrow_mut();
                guard
                    .as_mut()
                    .and_then(|a11y| a11y.update_view_focus(false))
            } else {
                None
            };
            raise_events(pending);
        }
    }
);

fn create_window_delegate(
    mtm: MainThreadMarker,
    shared: Rc<MacOsWindowShared>,
    weak_view: Weak<KytrixView>,
    weak_window: Weak<KytrixWindow>,
) -> Retained<KytrixWindowDelegate> {
    let alloc = mtm
        .alloc::<KytrixWindowDelegate>()
        .set_ivars(WindowDelegateIvars {
            shared,
            weak_view,
            weak_window,
        });
    unsafe { objc2::msg_send![super(alloc), init] }
}

struct AppearanceObserverIvars {
    shared: Rc<MacOsWindowShared>,
    weak_window: Weak<KytrixWindow>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppearanceObserverIvars]
    struct KytrixAppearanceObserver;

    unsafe impl NSObjectProtocol for KytrixAppearanceObserver {}

    impl KytrixAppearanceObserver {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe_value(
            &self,
            _key_path: Option<&NSString>,
            _object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            self.ivars()
                .shared
                .push_appearance_if_changed(is_system_dark_mode());
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }

        #[unsafe(method(handleAppleInterfaceThemeChanged:))]
        fn handle_theme_changed(&self, _notification: &NSNotification) {
            self.ivars()
                .shared
                .push_appearance_if_changed(is_system_dark_mode());
            sync_weak_window_traffic_lights(&self.ivars().weak_window);
        }
    }
);

fn create_appearance_observer(
    mtm: MainThreadMarker,
    shared: Rc<MacOsWindowShared>,
    weak_window: Weak<KytrixWindow>,
) -> Retained<KytrixAppearanceObserver> {
    let alloc = mtm
        .alloc::<KytrixAppearanceObserver>()
        .set_ivars(AppearanceObserverIvars {
            shared,
            weak_window,
        });
    unsafe { objc2::msg_send![super(alloc), init] }
}

fn window_content_logical_size(window: &NSWindow) -> SizeF {
    let r = window.contentRectForFrameRect(window.frame());
    SizeF::new(
        (r.size.width as f32).max(1.0),
        (r.size.height as f32).max(1.0),
    )
}

fn window_refresh_rate_hz(window: &NSWindow) -> f64 {
    let mtm = unsafe { MainThreadMarker::new_unchecked() };
    window
        .screen()
        .or_else(|| NSScreen::mainScreen(mtm))
        .map_or(60.0, |s| {
            (s.maximumFramesPerSecond() as f64).clamp(24.0, 240.0)
        })
}

pub(crate) fn is_on_traffic_light_button_with(
    pt_in_window: NSPoint,
    button_rect: &mut dyn FnMut(NSWindowButton) -> Option<NSRect>,
) -> bool {
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(rect) = button_rect(kind)
            && pt_in_window.x >= rect.origin.x
            && pt_in_window.x <= rect.origin.x + rect.size.width
            && pt_in_window.y >= rect.origin.y
            && pt_in_window.y <= rect.origin.y + rect.size.height
        {
            return true;
        }
    }
    false
}

fn is_on_traffic_light_button(window: &NSWindow, pt_in_window: NSPoint) -> bool {
    is_on_traffic_light_button_with(pt_in_window, &mut |kind| {
        window
            .standardWindowButton(kind)
            .map(|btn| btn.convertRect_toView(btn.bounds(), None))
    })
}

pub struct MacOsWindow {
    window: Retained<KytrixWindow>,
    view: Retained<KytrixView>,
    metal_layer: Retained<CAMetalLayer>,
    display_link_slot: Arc<DisplayLinkDrawableSlot>,
    display_link_delegate: Option<Retained<KytrixDisplayLinkDelegate>>,
    window_delegate: Option<Retained<KytrixWindowDelegate>>,
    appearance_observer: Retained<KytrixAppearanceObserver>,
    shared: Rc<MacOsWindowShared>,
    ime_actions: Arc<Mutex<Vec<MacOsImeAction>>>,
    view_events: Arc<Mutex<Vec<WindowEvent>>>,
    modifiers: Arc<Mutex<Modifiers>>,
    pending_key_ctx: Arc<Mutex<Option<(u16, bool, Modifiers)>>>,
    a11y: Rc<RefCell<Option<MacOsA11yAdapter>>>,
    pending_titlebar_drag: Rc<Cell<Option<PendingTitlebarDrag>>>,
    chrome: ChromeLayout,
    borderless_chrome: bool,
    resizable: bool,
    pending_reveal: bool,
}

impl MacOsWindow {
    pub fn create(config: &WindowConfig, dispatcher: Dispatcher) -> Result<Self, WindowError> {
        Self::create_with_rasterizer(config, dispatcher, None)
    }

    pub fn create_with_rasterizer(
        config: &WindowConfig,
        dispatcher: Dispatcher,
        cursor_rasterizer: Option<CursorRasterizer>,
    ) -> Result<Self, WindowError> {
        MainThreadMarker::new()
            .ok_or_else(|| WindowError::WindowCreate("macOS window requires main thread".into()))
            .map(|mtm| {
                let mut mask = NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable;
                if config.resizable {
                    mask |= NSWindowStyleMask::Resizable;
                }
                if config.borderless_chrome {
                    mask |= NSWindowStyleMask::FullSizeContentView;
                }
                let rect = NSRect::new(
                    (*WINDOW_ORIGIN_FN.lock())(),
                    NSSize::new(
                        f64::from(config.size.width.max(1.0)),
                        f64::from(config.size.height.max(1.0)),
                    ),
                );
                let initial_titlebar_h = if config.borderless_chrome {
                    f64::from(MACOS_TITLEBAR_HEIGHT)
                } else {
                    0.0
                };
                let window = create_kytrix_window(mtm, rect, mask);
                let title = NSString::from_str(&config.title);
                window.setTitle(&title);
                configure_window_chrome(
                    &window,
                    config.borderless_chrome,
                    config.resizable,
                    config.dark_mode,
                );
                let native_min_x = measure_window_traffic_light_min_x(&window);
                window.ivars().native_traffic_light_min_x.set(native_min_x);
                window
                    .ivars()
                    .traffic_light_titlebar_height
                    .set(initial_titlebar_h);
                if let Some(min) = config.min_size {
                    window.setMinSize(NSSize::new(f64::from(min.width), f64::from(min.height)));
                }
                if let Some(max) = config.max_size {
                    window.setMaxSize(NSSize::new(f64::from(max.width), f64::from(max.height)));
                }
                let scale = normalize_scale(window.backingScaleFactor() as f32);
                let dpr = scale.max(1.0);
                let initial_size = window_content_logical_size(&window);
                let refresh_hz = window_refresh_rate_hz(&window);

                let ime = Arc::new(Mutex::new(MacOsImeState::default()));
                let ime_actions = Arc::new(Mutex::new(Vec::new()));
                let view_events = Arc::new(Mutex::new(Vec::with_capacity(16)));
                let window_size = Arc::new(Mutex::new(initial_size));
                let modifiers = Arc::new(Mutex::new(Modifiers::empty()));
                let pending_key_ctx = Arc::new(Mutex::new(None));
                let cursor_state = Arc::new(Mutex::new((CursorKind::Default, scale)));
                let cursor_bank = Rc::new(RefCell::new(MacOsCursorBank::new(cursor_rasterizer)));
                let pointer_inside = Arc::new(AtomicBool::new(false));
                let command_held_keys = Arc::new(Mutex::new(Vec::new()));
                let sys_dark = is_system_dark_mode();
                let last_appearance = Arc::new(Mutex::new(Some(appearance_from_dark(sys_dark))));
                let a11y: Rc<RefCell<Option<MacOsA11yAdapter>>> = Rc::new(RefCell::new(None));
                let pending_titlebar_drag = Rc::new(Cell::new(None));

                let view = create_kytrix_view(
                    mtm,
                    NSRect::new(
                        NSPoint::new(0.0, 0.0),
                        NSSize::new(
                            f64::from(initial_size.width.max(1.0)),
                            f64::from(initial_size.height.max(1.0)),
                        ),
                    ),
                    MacOsViewIvars {
                        ime: Arc::clone(&ime),
                        ime_actions: Arc::clone(&ime_actions),
                        view_events: Arc::clone(&view_events),
                        window_size: Arc::clone(&window_size),
                        modifiers: Arc::clone(&modifiers),
                        pending_key_ctx: Arc::clone(&pending_key_ctx),
                        cursor_state: Arc::clone(&cursor_state),
                        cursor_bank: Rc::clone(&cursor_bank),
                        pointer_inside: Arc::clone(&pointer_inside),
                        command_held_keys: Arc::clone(&command_held_keys),
                        last_appearance: Arc::clone(&last_appearance),
                        a11y: Rc::clone(&a11y),
                        pending_titlebar_drag: Rc::clone(&pending_titlebar_drag),
                    },
                );

                let metal_layer = CAMetalLayer::new();
                metal_layer.setContentsScale(f64::from(dpr));
                metal_layer.setDrawableSize(CGSize::new(
                    (f64::from(initial_size.width) * f64::from(dpr))
                        .round()
                        .max(1.0),
                    (f64::from(initial_size.height) * f64::from(dpr))
                        .round()
                        .max(1.0),
                ));
                let base_layer: &CALayer = &metal_layer;
                view.setLayer(Some(base_layer));
                view.setWantsLayer(true);

                let tracking_opts = NSTrackingAreaOptions::MouseEnteredAndExited
                    | NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::CursorUpdate
                    | NSTrackingAreaOptions::ActiveInKeyWindow
                    | NSTrackingAreaOptions::InVisibleRect;
                let owner_obj: &AnyObject =
                    unsafe { &*(Retained::as_ptr(&view) as *const AnyObject) };
                let tracking_area = unsafe {
                    NSTrackingArea::initWithRect_options_owner_userInfo(
                        NSTrackingArea::alloc(),
                        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0)),
                        tracking_opts,
                        Some(owner_obj),
                        None,
                    )
                };
                view.addTrackingArea(&tracking_area);

                window.setContentView(Some(&view));
                let _ = window.makeFirstResponder(Some(&view));

                let view_ptr = Retained::as_ptr(&view) as *mut c_void;
                *a11y.borrow_mut() =
                    Some(unsafe { MacOsA11yAdapter::new(view_ptr, true, dispatcher) });

                let shared = Rc::new(MacOsWindowShared {
                    pending_inputs: Mutex::new(Vec::with_capacity(64)),
                    close_requested: AtomicBool::new(false),
                    in_modal_loop: Arc::new(AtomicBool::new(false)),
                    minimized: AtomicBool::new(window.isMiniaturized()),
                    maximized: AtomicBool::new(window.isZoomed()),
                    focused: AtomicBool::new(window.isKeyWindow()),
                    pending_geometry: Mutex::new(None),
                    refresh_rate_bits: AtomicU64::new(refresh_hz.to_bits()),
                    scale_bits: AtomicU32::new(scale.to_bits()),
                    window_size,
                    cursor_state,
                    cursor_bank,
                    pressed_buttons: Mutex::new(0),
                    pointer_captured: AtomicBool::new(false),
                    command_held_keys,
                    last_appearance,
                    ime,
                    display_link: RefCell::new(None),
                });

                let window_delegate = create_window_delegate(
                    mtm,
                    Rc::clone(&shared),
                    Weak::from_retained(&view),
                    Weak::from_retained(&window),
                );
                window.setDelegate(Some(ProtocolObject::from_ref(&*window_delegate)));

                let appearance_observer = create_appearance_observer(
                    mtm,
                    Rc::clone(&shared),
                    Weak::from_retained(&window),
                );
                let app = NSApplication::sharedApplication(mtm);
                let obs_obj: &NSObject = &appearance_observer;
                unsafe {
                    app.addObserver_forKeyPath_options_context(
                        obs_obj,
                        ns_string!("effectiveAppearance"),
                        NSKeyValueObservingOptions::New,
                        std::ptr::null_mut(),
                    );
                    let dist = NSDistributedNotificationCenter::defaultCenter();
                    dist.addObserver_selector_name_object(
                        obs_obj,
                        sel!(handleAppleInterfaceThemeChanged:),
                        Some(ns_string!("AppleInterfaceThemeChangedNotification")),
                        None,
                    );
                }

                (*POST_CREATE_FN.lock())(&window);

                let initial_chrome = ChromeLayout {
                    titlebar_height: if config.borderless_chrome {
                        (MACOS_TITLEBAR_HEIGHT * dpr).round() as i32
                    } else {
                        0
                    },
                    resize_border: 0,
                    maximize_button_rect: None,
                    drag_rects: Vec::new(),
                };

                let this = Self {
                    window,
                    view,
                    metal_layer,
                    display_link_slot: DisplayLinkDrawableSlot::new(),
                    display_link_delegate: None,
                    window_delegate: Some(window_delegate),
                    appearance_observer,
                    shared,
                    ime_actions,
                    view_events,
                    modifiers,
                    pending_key_ctx,
                    a11y,
                    pending_titlebar_drag,
                    chrome: initial_chrome,
                    borderless_chrome: config.borderless_chrome,
                    resizable: config.resizable,
                    pending_reveal: true,
                };
                this.set_dark_mode(config.dark_mode);
                sync_kytrix_window_traffic_lights(&this.window);
                this
            })
    }

    pub fn surface_handle(&self) -> MacOsSurfaceHandle {
        let layer_ptr = NonNull::new(
            Retained::as_ptr(&self.metal_layer)
                .cast_mut()
                .cast::<c_void>(),
        )
        .expect("CAMetalLayer pointer");
        let slot = Arc::clone(&self.display_link_slot);
        let display_link_attached = slot.attached_flag();
        let take_drawable: RawDrawableTakeFn = Arc::new(move || slot.take_raw());
        MacOsSurfaceHandle {
            layer_ptr,
            display_link_attached,
            take_drawable,
        }
    }

    pub fn ns_window(&self) -> &NSWindow {
        &self.window
    }

    pub fn ns_view(&self) -> &NSView {
        &self.view
    }

    pub fn attach_display_link(&mut self) {
        if self.shared.display_link.borrow().is_some() {
            return;
        }
        let delegate = create_display_link_delegate(Arc::clone(&self.display_link_slot));
        let link =
            CAMetalDisplayLink::initWithMetalLayer(CAMetalDisplayLink::alloc(), &self.metal_layer);
        link.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let hz = self.refresh_rate_hz() as f32;
        link.setPreferredFrameRateRange(CAFrameRateRange::new(24.0, hz, hz));
        link.setPreferredFrameLatency(1.0);
        link.setPaused(true);
        unsafe {
            link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes);
        }
        self.display_link_slot.set_attached(true);
        *self.shared.display_link.borrow_mut() = Some(link);
        self.display_link_delegate = Some(delegate);
    }

    pub fn metal_layer(&self) -> Retained<CAMetalLayer> {
        Retained::clone(&self.metal_layer)
    }

    pub fn display_link_slot(&self) -> Arc<DisplayLinkDrawableSlot> {
        Arc::clone(&self.display_link_slot)
    }

    pub fn set_display_link_paused(&self, paused: bool) {
        if let Some(link) = self.shared.display_link.borrow().as_ref()
            && link.isPaused() != paused
        {
            link.setPaused(paused);
        }
        if paused {
            self.display_link_slot.clear();
        }
    }

    pub fn has_display_link_drawable(&self) -> bool {
        self.display_link_slot.has_pending()
    }

    pub(crate) fn reveal_after_first_present_with(
        &mut self,
        is_visible: &dyn Fn(&NSWindow) -> bool,
    ) {
        if std::mem::replace(&mut self.pending_reveal, false) {
            reveal_window(&self.window);
            if is_visible(&self.window) {
                self.attach_display_link();
            }
        }
    }

    pub fn reveal_after_first_present(&mut self) {
        self.reveal_after_first_present_with(&|w| w.isVisible());
    }

    pub fn set_in_modal_loop(&self, in_modal: bool) {
        self.shared.in_modal_loop.store(in_modal, Ordering::Release);
    }

    pub fn is_in_modal_loop(&self) -> bool {
        self.shared.in_modal_loop.load(Ordering::Acquire)
    }

    pub fn pending_geometry(&self) -> Option<(SizeF, f32)> {
        *self.shared.pending_geometry.lock()
    }

    pub fn size(&self) -> SizeF {
        window_content_logical_size(&self.window)
    }

    pub fn scale_factor(&self) -> f32 {
        normalize_scale(self.window.backingScaleFactor() as f32)
    }

    pub fn refresh_rate_hz(&self) -> f64 {
        self.shared.refresh_rate_hz()
    }

    pub fn set_title(&self, title: &str) {
        let ns = NSString::from_str(title);
        self.window.setTitle(&ns);
    }

    pub fn set_dark_mode(&self, dark: bool) {
        update_window_background(&self.window, dark);
        if dark == is_system_dark_mode() {
            self.window.setAppearance(None);
        } else {
            let name = unsafe {
                if dark {
                    NSAppearanceNameDarkAqua
                } else {
                    NSAppearanceNameAqua
                }
            };
            let app = NSAppearance::appearanceNamed(name);
            self.window.setAppearance(app.as_deref());
        }
    }

    pub fn set_cursor(&mut self, cursor: CursorKind) {
        let scale = self.scale_factor();
        let changed = {
            let mut cs = self.shared.cursor_state.lock();
            let prev = *cs;
            *cs = (cursor, scale);
            prev.0 != cursor || prev.1.to_bits() != scale.to_bits()
        };
        if changed {
            self.shared.cursor_bank.borrow_mut().apply(cursor, scale);
        }
    }

    pub fn traffic_light_inset_left(&self) -> f32 {
        measure_window_traffic_light_inset_left(
            &self.window,
            self.window.ivars().native_traffic_light_min_x.get(),
        )
    }

    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        if self.borderless_chrome && chrome.titlebar_height > 0 {
            let logical_h =
                f64::from(chrome.titlebar_height) / f64::from(self.scale_factor().max(1.0));
            set_kytrix_window_titlebar_height(&self.window, logical_h);
        }
        self.chrome = chrome;
    }

    pub fn minimize(&self) {
        self.window.miniaturize(None);
    }

    pub fn toggle_maximize(&self) {
        if self.resizable {
            self.window.zoom(None);
        }
    }

    pub fn is_maximized(&self) -> bool {
        self.shared.maximized.load(Ordering::Acquire) || self.window.isZoomed()
    }

    pub fn is_minimized(&self) -> bool {
        self.shared.minimized.load(Ordering::Acquire) || self.window.isMiniaturized()
    }

    pub fn close(&mut self) {
        self.shared.close_requested.store(true, Ordering::Release);
        self.window.close();
    }

    pub fn close_requested(&self) -> bool {
        self.shared.close_requested.load(Ordering::Acquire)
    }

    pub(crate) fn sync_ime_state_with(
        &mut self,
        snapshot: Option<&EditorImeSnapshot>,
        input_context: Option<&NSTextInputContext>,
    ) {
        let size = self.size();
        *self.shared.window_size.lock() = size;
        let outcome = self.shared.ime.lock().sync_snapshot(snapshot);
        if outcome.should_discard_marked {
            self.ime_actions.lock().clear();
        }
        if let Some(ctx) = input_context {
            if outcome.should_discard_marked {
                ctx.discardMarkedText();
                self.ime_actions.lock().clear();
            }
            if outcome.should_invalidate_coords {
                ctx.invalidateCharacterCoordinates();
            }
        }
    }

    pub fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        let ctx = self.view.inputContext();
        self.sync_ime_state_with(snapshot, ctx.as_deref());
    }

    pub fn sync_a11y(&mut self, cbs: A11ySyncCallbacks<'_>) {
        let pending = {
            let mut guard = self.a11y.borrow_mut();
            guard
                .as_mut()
                .expect("macos a11y adapter initialized")
                .sync_callbacks(cbs)
        };
        raise_events(pending);
    }

    pub fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.a11y
            .borrow_mut()
            .as_mut()
            .map_or_else(Vec::new, MacOsA11yAdapter::drain_actions)
    }

    fn push_pointer_button(
        &self,
        down: bool,
        position: PointF,
        button: PointerButton,
        mask: u8,
        modifiers: Modifiers,
    ) {
        let mut pressed = self.shared.pressed_buttons.lock();
        if down {
            *pressed |= mask;
            self.shared.pointer_captured.store(true, Ordering::Release);
            self.shared
                .pending_inputs
                .lock()
                .push(WindowEvent::PointerDown {
                    position,
                    button,
                    modifiers,
                });
        } else {
            *pressed &= !mask;
            if *pressed == 0 {
                self.shared.pointer_captured.store(false, Ordering::Release);
            }
            self.shared
                .pending_inputs
                .lock()
                .push(WindowEvent::PointerUp {
                    position,
                    button,
                    modifiers,
                });
        }
    }

    fn pointer_pos(&self, ev: &NSEvent) -> (NSPoint, PointF) {
        let size = self.size();
        let pt_cocoa = ev.locationInWindow();
        let position = PointF::new(
            pt_cocoa.x as f32,
            flip_cocoa_y(pt_cocoa.y, f64::from(size.height)),
        );
        (pt_cocoa, position)
    }

    pub(crate) fn handle_ns_event_with(
        &mut self,
        ev: &NSEvent,
        interpret_keys: &mut dyn FnMut(&KytrixView, &NSEvent),
    ) -> bool {
        let modifiers = translate_macos_modifiers(ev.modifierFlags());
        match ev.r#type() {
            NSEventType::MouseMoved
            | NSEventType::LeftMouseDragged
            | NSEventType::RightMouseDragged
            | NSEventType::OtherMouseDragged => {
                let (_, position) = self.pointer_pos(ev);
                self.shared
                    .pending_inputs
                    .lock()
                    .push(WindowEvent::PointerMove {
                        position,
                        modifiers,
                    });
                false
            }
            NSEventType::LeftMouseDown => {
                self.pending_titlebar_drag.set(None);
                let (pt_cocoa, position) = self.pointer_pos(ev);
                if self.borderless_chrome && is_on_traffic_light_button(&self.window, pt_cocoa) {
                    return false;
                }
                if is_in_drag_region(position, self.scale_factor(), &self.chrome) {
                    let action = if ev.clickCount() == 2 {
                        PendingTitlebarDrag::DoubleClick {
                            resizable: self.resizable,
                        }
                    } else {
                        PendingTitlebarDrag::WindowDrag
                    };
                    self.pending_titlebar_drag.set(Some(action));
                } else {
                    self.push_pointer_button(true, position, PointerButton::Primary, 1, modifiers);
                }
                false
            }
            NSEventType::LeftMouseUp => {
                let (_, position) = self.pointer_pos(ev);
                self.push_pointer_button(false, position, PointerButton::Primary, 1, modifiers);
                false
            }
            NSEventType::RightMouseDown => {
                let (_, position) = self.pointer_pos(ev);
                self.push_pointer_button(true, position, PointerButton::Secondary, 2, modifiers);
                false
            }
            NSEventType::RightMouseUp => {
                let (_, position) = self.pointer_pos(ev);
                self.push_pointer_button(false, position, PointerButton::Secondary, 2, modifiers);
                false
            }
            NSEventType::OtherMouseDown | NSEventType::OtherMouseUp => {
                let (_, position) = self.pointer_pos(ev);
                let down = ev.r#type() == NSEventType::OtherMouseDown;
                let (button, mask) = translate_other_mouse_button(ev.buttonNumber());
                self.push_pointer_button(down, position, button, mask, modifiers);
                false
            }
            NSEventType::ScrollWheel => {
                let (_, position) = self.pointer_pos(ev);
                if let Some(delta) = normalize_macos_wheel(
                    ev.hasPreciseScrollingDeltas(),
                    ev.scrollingDeltaX(),
                    ev.scrollingDeltaY(),
                ) {
                    self.shared.pending_inputs.lock().push(WindowEvent::Scroll {
                        position,
                        delta,
                        phase: translate_scroll_phase(ev.phase(), ev.momentumPhase()),
                        modifiers,
                    });
                }
                false
            }
            NSEventType::FlagsChanged => {
                let prev = {
                    let mut m = self.modifiers.lock();
                    let p = *m;
                    *m = modifiers;
                    p
                };
                let changes = diff_modifier_flags(prev, modifiers, ev.keyCode());
                let mut inputs = self.shared.pending_inputs.lock();
                for (code, state) in changes {
                    inputs.push(WindowEvent::Key {
                        code,
                        state,
                        repeat: false,
                        text: None,
                        modifiers,
                    });
                }
                if prev.contains(Modifiers::META) && !modifiers.contains(Modifiers::META) {
                    release_command_held_keys(
                        &mut self.shared.command_held_keys.lock(),
                        modifiers,
                        &mut inputs,
                    );
                }
                true
            }
            NSEventType::KeyDown | NSEventType::KeyUp => {
                let down = ev.r#type() == NSEventType::KeyDown;
                let key_code = ev.keyCode();
                let code = translate_macos_keycode(key_code);
                let repeat = down && ev.isARepeat();
                *self.modifiers.lock() = modifiers;
                if is_system_menu_equivalent(code, modifiers) {
                    return false;
                }
                record_command_held_key(
                    &mut self.shared.command_held_keys.lock(),
                    code,
                    down,
                    modifiers,
                );
                let (ime_active, has_marked) = {
                    let ime = self.shared.ime.lock();
                    (ime.active, ime.has_marked_text())
                };
                if down
                    && ime_active
                    && !should_bypass_interpret_key_events(ime_active, has_marked, modifiers)
                {
                    *self.pending_key_ctx.lock() = Some((key_code, repeat, modifiers));
                    let before = self.ime_actions.lock().len();
                    interpret_keys(&self.view, ev);
                    *self.pending_key_ctx.lock() = None;
                    if self.ime_actions.lock().len() > before {
                        return true;
                    }
                }
                let text = (down
                    && !has_marked
                    && !modifiers.contains(Modifiers::META)
                    && !modifiers.contains(Modifiers::CTRL))
                .then(|| ev.characters().map(|s| s.to_string()))
                .flatten()
                .filter(|s| !s.is_empty() && !s.chars().all(char::is_control))
                .map(SmolStr::from);
                self.shared.pending_inputs.lock().push(WindowEvent::Key {
                    code,
                    state: if down { KeyState::Down } else { KeyState::Up },
                    repeat,
                    text,
                    modifiers,
                });
                true
            }
            _ => false,
        }
    }

    pub fn drain_inputs(&mut self) -> Vec<WindowEvent> {
        *self.shared.pending_geometry.lock() = None;
        let mut out = std::mem::take(&mut *self.shared.pending_inputs.lock());
        let view_evs = std::mem::take(&mut *self.view_events.lock());
        out.extend(view_evs);
        let actions = std::mem::take(&mut *self.ime_actions.lock());
        if !actions.is_empty() {
            let mut ime = self.shared.ime.lock();
            for action in actions {
                out.push(ime.apply_action(action));
            }
        }
        out
    }

    pub(crate) fn drop_with(&mut self, mtm: Option<MainThreadMarker>) {
        if let Some(link) = self.shared.display_link.borrow_mut().take() {
            link.invalidate();
            self.display_link_slot.set_attached(false);
            self.display_link_slot.clear();
        }
        self.window.setDelegate(None);
        drop(self.window_delegate.take());
        if let Some(mtm) = mtm {
            let app = NSApplication::sharedApplication(mtm);
            let obs_obj: &NSObject = &self.appearance_observer;
            unsafe {
                app.removeObserver_forKeyPath(obs_obj, ns_string!("effectiveAppearance"));
                let dist = NSDistributedNotificationCenter::defaultCenter();
                dist.removeObserver_name_object(
                    obs_obj,
                    Some(ns_string!("AppleInterfaceThemeChangedNotification")),
                    None,
                );
            }
        }
    }

    pub fn handle_ns_event(&mut self, ev: &NSEvent) -> bool {
        self.handle_ns_event_with(ev, &mut default_interpret_key_events)
    }
}

impl Drop for MacOsWindow {
    fn drop(&mut self) {
        self.drop_with(MainThreadMarker::new());
    }
}

pub struct MacOsWindowHost {
    window: MacOsWindow,
    dispatcher: Dispatcher,
    woken: Arc<AtomicBool>,
    last_vblank_wake: Option<Instant>,
}

impl MacOsWindowHost {
    fn new(window: MacOsWindow, dispatcher: Dispatcher, woken: Arc<AtomicBool>) -> Self {
        Self {
            window,
            dispatcher,
            woken,
            last_vblank_wake: None,
        }
    }

    pub fn size(&self) -> SizeF {
        self.window.size()
    }

    pub fn scale_factor(&self) -> f32 {
        self.window.scale_factor()
    }

    pub fn refresh_rate_hz(&self) -> f64 {
        self.window.refresh_rate_hz()
    }

    pub fn is_maximized(&self) -> bool {
        self.window.is_maximized()
    }

    pub fn is_minimized(&self) -> bool {
        self.window.is_minimized()
    }

    pub fn close_requested(&self) -> bool {
        self.window.close_requested()
    }

    pub fn uses_macos_chrome(&self) -> bool {
        true
    }

    pub fn macos_traffic_light_inset(&self) -> f32 {
        self.window.traffic_light_inset_left()
    }

    pub fn dispatcher(&self) -> Dispatcher {
        self.dispatcher.clone()
    }

    pub fn set_title(&mut self, title: &str) {
        self.window.set_title(title);
    }

    pub fn set_dark_mode(&mut self, dark: bool) {
        self.window.set_dark_mode(dark);
    }

    pub fn set_cursor(&mut self, cursor: CursorKind) {
        self.window.set_cursor(cursor);
    }

    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.window.set_chrome_layout(chrome);
    }

    pub fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        self.window.sync_ime_state(snapshot);
    }

    pub fn sync_a11y(&mut self, cbs: A11ySyncCallbacks<'_>) {
        self.window.sync_a11y(cbs);
    }

    pub fn drain_inputs(&mut self) -> Vec<WindowEvent> {
        self.window.drain_inputs()
    }

    pub fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.window.drain_a11y_actions()
    }

    pub fn pump(&mut self) -> bool {
        true
    }

    pub fn minimize(&mut self) {
        self.window.minimize();
    }

    pub fn toggle_maximize(&mut self) {
        self.window.toggle_maximize();
    }

    pub fn close(&mut self) {
        self.window.close();
    }

    pub fn is_in_modal_loop(&self) -> bool {
        self.window.is_in_modal_loop()
    }

    pub fn pending_geometry(&self) -> Option<(SizeF, f32)> {
        self.window.pending_geometry()
    }

    pub fn hold_before_input_sample(&mut self, ewma_frame_ms: f64, will_reconfigure_resize: bool) {
        let fallback_elapsed_ms = self
            .last_vblank_wake
            .map_or(0.0, |t| t.elapsed().as_secs_f64() * 1000.0);
        let refresh_hz = self.window.refresh_rate_hz();
        let target_s = self.window.display_link_slot.target_presentation_s();
        let elapsed_ms = compute_elapsed_from_target_presentation_ms(
            refresh_hz,
            target_s,
            CACurrentMediaTime(),
            fallback_elapsed_ms,
        );
        let hold_ms = compute_jit_sample_hold_ms(
            refresh_hz,
            ewma_frame_ms,
            elapsed_ms,
            self.is_in_modal_loop(),
            will_reconfigure_resize,
        );
        hold_run_loop_ms(hold_ms, &self.dispatcher, &self.woken, &|| {
            self.window.close_requested()
        });
    }

    pub fn reveal_after_first_present(&mut self) {
        self.window.reveal_after_first_present();
    }

    pub fn wait_for_next_frame(&mut self, active: bool, _timeout_ms: f64) {
        if active {
            self.last_vblank_wake = Some(Instant::now());
        }
    }
}

pub struct MacOsHost {
    event_loop: MacOsEventLoop,
    window: MacOsWindowHost,
}

impl MacOsHost {
    pub fn create(config: &WindowConfig) -> Result<Self, WindowError> {
        Self::create_with_rasterizer(config, None)
    }

    pub fn create_with_rasterizer(
        config: &WindowConfig,
        cursor_rasterizer: Option<CursorRasterizer>,
    ) -> Result<Self, WindowError> {
        let dispatcher = Dispatcher::new();
        MacOsEventLoop::new(dispatcher.clone()).and_then(|event_loop| {
            let woken = event_loop.woken_flag();
            MacOsWindow::create_with_rasterizer(config, dispatcher.clone(), cursor_rasterizer).map(
                |window| Self {
                    event_loop,
                    window: MacOsWindowHost::new(window, dispatcher, woken),
                },
            )
        })
    }

    pub fn surface_handle(&self) -> MacOsSurfaceHandle {
        self.window.window.surface_handle()
    }

    pub fn window(&self) -> &MacOsWindow {
        &self.window.window
    }

    pub fn window_mut(&mut self) -> &mut MacOsWindow {
        &mut self.window.window
    }

    pub fn window_host_mut(&mut self) -> &mut MacOsWindowHost {
        &mut self.window
    }

    pub fn size(&self) -> SizeF {
        self.window.size()
    }

    pub fn scale_factor(&self) -> f32 {
        self.window.scale_factor()
    }

    pub fn refresh_rate_hz(&self) -> f64 {
        self.window.refresh_rate_hz()
    }

    pub fn is_maximized(&self) -> bool {
        self.window.is_maximized()
    }

    pub fn is_minimized(&self) -> bool {
        self.window.is_minimized()
    }

    pub fn close_requested(&self) -> bool {
        self.window.close_requested()
    }

    pub fn uses_macos_chrome(&self) -> bool {
        self.window.uses_macos_chrome()
    }

    pub fn macos_traffic_light_inset(&self) -> f32 {
        self.window.macos_traffic_light_inset()
    }

    pub fn dispatcher(&self) -> Dispatcher {
        self.window.dispatcher()
    }

    pub fn set_title(&mut self, title: &str) {
        self.window.set_title(title);
    }

    pub fn set_dark_mode(&mut self, dark: bool) {
        self.window.set_dark_mode(dark);
    }

    pub fn set_cursor(&mut self, cursor: CursorKind) {
        self.window.set_cursor(cursor);
    }

    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.window.set_chrome_layout(chrome);
    }

    pub fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        self.window.sync_ime_state(snapshot);
    }

    pub fn sync_a11y(&mut self, cbs: A11ySyncCallbacks<'_>) {
        self.window.sync_a11y(cbs);
    }

    pub fn drain_inputs(&mut self) -> Vec<WindowEvent> {
        self.window.drain_inputs()
    }

    pub fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.window.drain_a11y_actions()
    }

    pub fn minimize(&mut self) {
        self.window.minimize();
    }

    pub fn toggle_maximize(&mut self) {
        self.window.toggle_maximize();
    }

    pub fn close(&mut self) {
        self.window.close();
    }

    pub fn is_in_modal_loop(&self) -> bool {
        self.window.is_in_modal_loop()
    }

    pub fn pending_geometry(&self) -> Option<(SizeF, f32)> {
        self.window.pending_geometry()
    }

    pub fn hold_before_input_sample(&mut self, ewma_frame_ms: f64, will_reconfigure_resize: bool) {
        self.window
            .hold_before_input_sample(ewma_frame_ms, will_reconfigure_resize);
    }

    pub fn reveal_after_first_present(&mut self) {
        self.window.reveal_after_first_present();
    }

    pub fn pump(&mut self) -> bool {
        self.pump_with(&mut MacOsEventLoop::pump_events)
    }

    pub(crate) fn pump_with(
        &mut self,
        pump_events: &mut dyn FnMut(&MacOsEventLoop, &mut dyn FnMut(&NSEvent) -> bool) -> bool,
    ) -> bool {
        let win = &mut self.window.window;
        let pumped = pump_events(&self.event_loop, &mut |ev| win.handle_ns_event(ev));
        pumped && self.window.pump()
    }

    pub fn pump_with_modal_step<E>(
        &mut self,
        on_modal_step: &mut dyn FnMut(&mut MacOsWindowHost) -> Result<(), E>,
    ) -> Result<bool, E> {
        self.pump_with_modal_step_with(
            on_modal_step,
            &mut default_next_event,
            &mut default_modal_observer,
            &mut default_dispatch_event,
        )
    }

    pub(crate) fn pump_with_modal_step_with<E>(
        &mut self,
        on_modal_step: &mut dyn FnMut(&mut MacOsWindowHost) -> Result<(), E>,
        next_event: &mut dyn FnMut(&NSApplication) -> Option<Retained<NSEvent>>,
        make_observer: &mut dyn FnMut(
            &mut CFRunLoopObserverContext,
        ) -> Option<CFRetained<CFRunLoopObserver>>,
        dispatch_event: &mut dyn FnMut(&NSApplication, &NSEvent, Option<&ModalObserverGuard<'_>>),
    ) -> Result<bool, E> {
        let in_modal = Arc::clone(&self.window.window.shared.in_modal_loop);
        let mut step_err: Option<E> = None;
        let alive = self.event_loop.pump_events_with_modal_with(
            &mut self.window,
            in_modal,
            &mut |wh, ev| wh.window.handle_ns_event(ev),
            &mut |wh| {
                if step_err.is_none()
                    && let Err(e) = on_modal_step(wh)
                {
                    step_err = Some(e);
                }
            },
            next_event,
            make_observer,
            dispatch_event,
        );
        if let Some(err) = step_err {
            return Err(err);
        }
        Ok(alive)
    }

    pub fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        self.wait_for_next_frame_with_visibility(active, timeout_ms, &|w| w.isVisible());
    }

    pub(crate) fn wait_for_next_frame_with_visibility(
        &mut self,
        active: bool,
        timeout_ms: f64,
        is_visible: &dyn Fn(&NSWindow) -> bool,
    ) {
        if active && is_visible(&self.window.window.window) {
            self.window.window.attach_display_link();
        }
        let wait_ms = if active && self.window.window.display_link_slot.is_attached() {
            let period_ms = (1000.0 / self.window.window.refresh_rate_hz()).clamp(1.0, 42.0);
            timeout_ms.max(period_ms)
        } else {
            timeout_ms
        };
        self.event_loop.wait_for_next_frame_with(
            active,
            wait_ms,
            &|| self.window.window.has_display_link_drawable(),
            &|| self.window.window.close_requested(),
            &|paused| self.window.window.set_display_link_paused(paused),
        );
        self.window.wait_for_next_frame(active, wait_ms);
    }
}

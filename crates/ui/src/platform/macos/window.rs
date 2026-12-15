use std::{ffi::c_void, ptr::NonNull, sync::Arc};

use accesskit::ActionRequest;
use objc2::{MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSBackingStoreType, NSCursor, NSEvent, NSEventModifierFlags, NSEventPhase, NSEventType,
    NSScreen, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSPoint, NSRect, NSSize, NSString};
use parking_lot::Mutex;
use raw_window_handle::{
    AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use smol_str::SmolStr;

use crate::{
    app::Window,
    error::{EngineError, PlatformError},
    event::{
        EditorImeSnapshot, InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollPhase,
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::{
        host::open_external_url,
        macos::{
            a11y::MacOsA11yAdapter,
            chrome::{flip_cocoa_y, is_in_drag_region},
            clipboard::MacOsClipboard,
            event_loop::MacOsEventLoop,
            ime::{KytrixView, MacOsImeAction, MacOsImeState, MacOsViewIvars},
        },
        scroll::normalize_macos_wheel,
        types::{ChromeLayout, Clipboard, PlatformHost},
    },
    render::{capacity::BackendMode, wgpu_backend::WgpuRenderer},
    runtime::{
        desktop::DesktopApp,
        types::{Dispatcher, WindowConfig, WindowDelegate},
    },
    style::Cursor,
};

pub fn translate_macos_modifiers(flags: NSEventModifierFlags) -> Modifiers {
    let mut out = Modifiers::empty();
    if flags.contains(NSEventModifierFlags::Shift) {
        out |= Modifiers::SHIFT;
    }
    if flags.contains(NSEventModifierFlags::Control) {
        out |= Modifiers::CTRL;
    }
    if flags.contains(NSEventModifierFlags::Option) {
        out |= Modifiers::ALT;
    }
    if flags.contains(NSEventModifierFlags::Command) {
        out |= Modifiers::META;
    }
    out
}

pub fn translate_scroll_phase(phase: NSEventPhase, momentum: NSEventPhase) -> ScrollPhase {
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

pub fn translate_macos_keycode(code: u16) -> KeyCode {
    use KeyCode::*;
    match code {
        0 => KeyA,
        1 => KeyS,
        2 => KeyD,
        3 => KeyF,
        4 => KeyH,
        5 => KeyG,
        6 => KeyZ,
        7 => KeyX,
        8 => KeyC,
        9 => KeyV,
        11 => KeyB,
        12 => KeyQ,
        13 => KeyW,
        14 => KeyE,
        15 => KeyR,
        16 => KeyY,
        17 => KeyT,
        18 => Digit1,
        19 => Digit2,
        20 => Digit3,
        21 => Digit4,
        22 => Digit6,
        23 => Digit5,
        24 => Equal,
        25 => Digit9,
        26 => Digit7,
        27 => Minus,
        28 => Digit8,
        29 => Digit0,
        30 => BracketRight,
        31 => KeyO,
        32 => KeyU,
        33 => BracketLeft,
        34 => KeyI,
        35 => KeyP,
        36 | 76 => Enter,
        37 => KeyL,
        38 => KeyJ,
        39 => Quote,
        40 => KeyK,
        41 => Semicolon,
        42 => Backslash,
        43 => Comma,
        44 => Slash,
        45 => KeyN,
        46 => KeyM,
        47 => Period,
        48 => Tab,
        49 => Space,
        50 => Backquote,
        51 => Backspace,
        53 => Escape,
        54 => MetaRight,
        55 => MetaLeft,
        56 => ShiftLeft,
        58 => AltLeft,
        59 => ControlLeft,
        60 => ShiftRight,
        61 => AltRight,
        62 => ControlRight,
        96 => F5,
        97 => F6,
        98 => F7,
        99 => F3,
        100 => F8,
        101 => F9,
        103 => F11,
        109 => F10,
        111 => F12,
        115 => Home,
        116 => PageUp,
        117 => Delete,
        118 => F4,
        119 => End,
        120 => F2,
        121 => PageDown,
        122 => F1,
        123 => ArrowLeft,
        124 => ArrowRight,
        125 => ArrowDown,
        126 => ArrowUp,
        other => Unknown(other as u32),
    }
}

pub fn apply_macos_cursor(cursor: Cursor) {
    let c = match cursor {
        Cursor::Default => NSCursor::arrowCursor(),
        Cursor::Pointer => NSCursor::pointingHandCursor(),
        Cursor::Text => NSCursor::IBeamCursor(),
        Cursor::Grab | Cursor::Move => NSCursor::openHandCursor(),
        Cursor::Grabbing => NSCursor::closedHandCursor(),
        Cursor::NotAllowed => NSCursor::operationNotAllowedCursor(),
        Cursor::ResizeEw => NSCursor::columnResizeCursor(),
        Cursor::ResizeNs | Cursor::RowResize => NSCursor::rowResizeCursor(),
        Cursor::ResizeNwse | Cursor::ResizeNesw => NSCursor::arrowCursor(),
        Cursor::Crosshair => NSCursor::crosshairCursor(),
    };
    c.set();
}

static WINDOW_ORIGIN_FN: Mutex<fn() -> NSPoint> = Mutex::new(default_window_origin);
static POST_CREATE_FN: Mutex<fn(&NSWindow)> = Mutex::new(noop_post_create);

pub(crate) fn default_window_origin() -> NSPoint {
    NSPoint::new(0.0, 0.0)
}

pub(crate) fn stealth_window_origin() -> NSPoint {
    NSPoint::new(-20000.0, -20000.0)
}

pub(crate) fn replace_window_origin(f: fn() -> NSPoint) -> fn() -> NSPoint {
    std::mem::replace(&mut *WINDOW_ORIGIN_FN.lock(), f)
}

pub(crate) fn noop_post_create(_window: &NSWindow) {}

pub(crate) fn stealth_post_create(window: &NSWindow) {
    window.setAlphaValue(0.0);
    window.setIgnoresMouseEvents(true);
}

pub(crate) fn replace_post_create(f: fn(&NSWindow)) -> fn(&NSWindow) {
    std::mem::replace(&mut *POST_CREATE_FN.lock(), f)
}

pub struct MacOsWindow {
    window: Retained<NSWindow>,
    view: Retained<KytrixView>,
    a11y: MacOsA11yAdapter,
    ime: Arc<Mutex<MacOsImeState>>,
    ime_actions: Arc<Mutex<Vec<MacOsImeAction>>>,
    ime_window_size: Arc<Mutex<LogicalSize>>,
    ime_modifiers: Arc<Mutex<Modifiers>>,
    ime_candidate_rect: (f64, f64, f64, f64),
    chrome: ChromeLayout,
    pending_inputs: Vec<InputKind>,
    last_size: LogicalSize,
    last_scale: ScaleFactor,
    last_focused: bool,
    cursor: Cursor,
    close_requested: bool,
}

impl MacOsWindow {
    pub fn create(config: &WindowConfig, dispatcher: Dispatcher) -> Result<Self, PlatformError> {
        MainThreadMarker::new()
            .ok_or_else(|| PlatformError::WindowCreate("macOS window requires main thread".into()))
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
                        f64::from(config.size.width.0.max(1.0)),
                        f64::from(config.size.height.0.max(1.0)),
                    ),
                );
                let window = unsafe {
                    NSWindow::initWithContentRect_styleMask_backing_defer(
                        NSWindow::alloc(mtm),
                        rect,
                        mask,
                        NSBackingStoreType::Buffered,
                        false,
                    )
                };
                let title = NSString::from_str(&config.title);
                window.setTitle(&title);
                if config.borderless_chrome {
                    window.setTitlebarAppearsTransparent(true);
                    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
                }
                if let Some(min) = config.min_size {
                    window.setMinSize(NSSize::new(f64::from(min.width.0), f64::from(min.height.0)));
                }
                if let Some(max) = config.max_size {
                    window.setMaxSize(NSSize::new(f64::from(max.width.0), f64::from(max.height.0)));
                }
                let ime = Arc::new(Mutex::new(MacOsImeState::default()));
                let ime_actions = Arc::new(Mutex::new(Vec::new()));
                let ime_window_size = Arc::new(Mutex::new(config.size));
                let ime_modifiers = Arc::new(Mutex::new(Modifiers::empty()));
                let view = KytrixView::new(
                    mtm,
                    rect,
                    MacOsViewIvars {
                        ime: Arc::clone(&ime),
                        ime_actions: Arc::clone(&ime_actions),
                        window_size: Arc::clone(&ime_window_size),
                        modifiers: Arc::clone(&ime_modifiers),
                    },
                );
                view.setWantsLayer(true);
                let scale = ScaleFactor::new(window.backingScaleFactor() as f32);
                window.setContentView(Some(&view));
                (*POST_CREATE_FN.lock())(&window);
                window.makeKeyAndOrderFront(None);
                let view_ptr = Retained::as_ptr(&view) as *mut c_void;
                let a11y = unsafe { MacOsA11yAdapter::new(view_ptr, true, dispatcher) };
                let this = Self {
                    window,
                    view,
                    a11y,
                    ime,
                    ime_actions,
                    ime_window_size,
                    ime_modifiers,
                    ime_candidate_rect: (0.0, 0.0, 1.0, 1.0),
                    chrome: ChromeLayout::default(),
                    pending_inputs: Vec::with_capacity(64),
                    last_size: config.size,
                    last_scale: scale,
                    last_focused: true,
                    cursor: Cursor::Default,
                    close_requested: false,
                };
                this.set_dark_mode(config.dark_mode);
                this
            })
    }

    pub fn raw_display_handle(&self) -> RawDisplayHandle {
        RawDisplayHandle::AppKit(AppKitDisplayHandle::new())
    }

    pub fn raw_window_handle(&self) -> RawWindowHandle {
        let ptr = NonNull::from(&*self.view).cast::<c_void>();
        RawWindowHandle::AppKit(AppKitWindowHandle::new(ptr))
    }

    pub fn size(&self) -> LogicalSize {
        let r = self.window.contentRectForFrameRect(self.window.frame());
        LogicalSize::new(
            px((r.size.width as f32).max(1.0)),
            px((r.size.height as f32).max(1.0)),
        )
    }

    pub fn scale_factor(&self) -> ScaleFactor {
        ScaleFactor::new(self.window.backingScaleFactor() as f32)
    }

    pub fn refresh_rate_hz(&self) -> f64 {
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        NSScreen::mainScreen(mtm).map_or(60.0, |s| {
            (s.maximumFramesPerSecond() as f64).clamp(24.0, 240.0)
        })
    }

    pub fn set_title(&self, title: &str) {
        let ns = NSString::from_str(title);
        self.window.setTitle(&ns);
    }

    pub fn set_dark_mode(&self, dark: bool) {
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

    pub fn set_cursor(&mut self, cursor: Cursor) {
        if std::mem::replace(&mut self.cursor, cursor) != cursor {
            apply_macos_cursor(cursor);
        }
    }

    pub fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.chrome = chrome;
    }

    pub fn minimize(&self) {
        self.window.miniaturize(None);
    }

    pub fn toggle_maximize(&self) {
        self.window.zoom(None);
    }

    pub fn is_maximized(&self) -> bool {
        self.window.isZoomed()
    }

    pub fn is_minimized(&self) -> bool {
        self.window.isMiniaturized()
    }

    pub fn close(&mut self) {
        self.close_requested = true;
        self.window.close();
    }

    pub fn close_requested(&self) -> bool {
        self.close_requested
    }

    pub fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        let size = self.size();
        *self.ime_window_size.lock() = size;
        let mut ime = self.ime.lock();
        let _ = ime.sync_snapshot(snapshot);
        self.ime_candidate_rect = ime.candidate_rect_cocoa(size);
    }

    pub fn sync_a11y(&mut self, window: &mut Window) {
        self.a11y.sync_window(window);
    }

    pub fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.a11y.drain_actions()
    }

    pub fn handle_ns_event(&mut self, ev: &NSEvent) {
        let size = self.size();
        let pt_cocoa = ev.locationInWindow();
        let position = LogicalPoint::new(
            px(pt_cocoa.x as f32),
            px(flip_cocoa_y(pt_cocoa.y, f64::from(size.height.0))),
        );
        let modifiers = translate_macos_modifiers(ev.modifierFlags());
        match ev.r#type() {
            NSEventType::MouseMoved
            | NSEventType::LeftMouseDragged
            | NSEventType::RightMouseDragged
            | NSEventType::OtherMouseDragged => {
                self.pending_inputs.push(InputKind::PointerMove {
                    position,
                    modifiers,
                });
            }
            NSEventType::LeftMouseDown => {
                if is_in_drag_region(position, self.scale_factor().value(), &self.chrome) {
                    self.window.performWindowDragWithEvent(ev);
                } else {
                    self.pending_inputs.push(InputKind::PointerDown {
                        position,
                        button: PointerButton::Primary,
                        modifiers,
                    });
                }
            }
            NSEventType::LeftMouseUp => {
                self.pending_inputs.push(InputKind::PointerUp {
                    position,
                    button: PointerButton::Primary,
                    modifiers,
                });
            }
            NSEventType::RightMouseDown => {
                self.pending_inputs.push(InputKind::PointerDown {
                    position,
                    button: PointerButton::Secondary,
                    modifiers,
                });
            }
            NSEventType::RightMouseUp => {
                self.pending_inputs.push(InputKind::PointerUp {
                    position,
                    button: PointerButton::Secondary,
                    modifiers,
                });
            }
            NSEventType::ScrollWheel => {
                if let Some(delta) = normalize_macos_wheel(
                    ev.hasPreciseScrollingDeltas(),
                    ev.scrollingDeltaX(),
                    ev.scrollingDeltaY(),
                ) {
                    self.pending_inputs.push(InputKind::Scroll {
                        position,
                        delta,
                        phase: translate_scroll_phase(ev.phase(), ev.momentumPhase()),
                        modifiers,
                    });
                }
            }
            NSEventType::KeyDown | NSEventType::KeyUp => {
                let down = ev.r#type() == NSEventType::KeyDown;
                *self.ime_modifiers.lock() = modifiers;
                if down && self.ime.lock().active {
                    let before = self.ime_actions.lock().len();
                    self.view.interpretKeyEvents(&NSArray::from_slice(&[ev]));
                    if self.ime_actions.lock().len() > before {
                        return;
                    }
                }
                let text = (down && !self.ime.lock().has_marked_text())
                    .then(|| ev.characters().map(|s| s.to_string()))
                    .flatten()
                    .filter(|s| !s.is_empty() && !s.chars().all(char::is_control))
                    .map(SmolStr::from);
                self.pending_inputs.push(InputKind::Key {
                    code: translate_macos_keycode(ev.keyCode()),
                    state: if down { KeyState::Down } else { KeyState::Up },
                    repeat: down && ev.isARepeat(),
                    text,
                    modifiers,
                });
            }
            _ => {}
        }
    }

    pub fn poll_geometry_changes(&mut self) {
        let size = self.size();
        let scale = self.scale_factor();
        if size != self.last_size || scale != self.last_scale {
            self.last_size = size;
            self.last_scale = scale;
            self.pending_inputs
                .push(InputKind::WindowResized { size, scale });
        }
        let focused = self.window.isKeyWindow();
        if focused != self.last_focused {
            self.last_focused = focused;
            self.a11y.update_view_focus(focused);
            self.pending_inputs
                .push(InputKind::WindowFocusChanged { focused });
        }
    }

    pub fn drain_inputs(&mut self) -> Vec<InputKind> {
        let actions = std::mem::take(&mut *self.ime_actions.lock());
        if !actions.is_empty() {
            let mut ime = self.ime.lock();
            for action in actions {
                if let Some(ev) = ime.apply_action(action) {
                    self.pending_inputs.push(ev);
                }
            }
        }
        std::mem::take(&mut self.pending_inputs)
    }
}

pub(crate) struct MacOsHost {
    event_loop: MacOsEventLoop,
    window: MacOsWindow,
    clipboard: MacOsClipboard,
}

impl MacOsHost {
    pub(crate) fn create(config: &WindowConfig) -> Result<Self, PlatformError> {
        let dispatcher = Dispatcher::new();
        MacOsEventLoop::new(dispatcher.clone()).and_then(|event_loop| {
            MacOsWindow::create(config, dispatcher).map(|window| Self {
                event_loop,
                window,
                clipboard: MacOsClipboard::new(),
            })
        })
    }
    pub(crate) fn window(&self) -> &MacOsWindow {
        &self.window
    }
}

impl PlatformHost for MacOsHost {
    fn size(&self) -> LogicalSize {
        self.window.size()
    }
    fn scale_factor(&self) -> ScaleFactor {
        self.window.scale_factor()
    }
    fn refresh_rate_hz(&self) -> f64 {
        self.window.refresh_rate_hz()
    }
    fn is_maximized(&self) -> bool {
        self.window.is_maximized()
    }
    fn is_minimized(&self) -> bool {
        self.window.is_minimized()
    }
    fn close_requested(&self) -> bool {
        self.window.close_requested()
    }
    fn uses_macos_chrome(&self) -> bool {
        true
    }
    fn dispatcher(&self) -> Dispatcher {
        self.event_loop.dispatcher().clone()
    }
    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        Box::new(MacOsClipboard::new())
    }
    fn set_clipboard_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.clipboard.set_text(text)
    }
    fn open_external_url(&mut self, url: &str) {
        open_external_url(url);
    }
    fn set_title(&mut self, title: &str) {
        self.window.set_title(title);
    }
    fn set_dark_mode(&mut self, dark: bool) {
        self.window.set_dark_mode(dark);
    }
    fn set_cursor(&mut self, cursor: Cursor) {
        self.window.set_cursor(cursor);
    }
    fn set_chrome_layout(&mut self, chrome: ChromeLayout) {
        self.window.set_chrome_layout(chrome);
    }
    fn sync_ime_state(&mut self, snapshot: Option<&EditorImeSnapshot>) {
        self.window.sync_ime_state(snapshot);
    }
    fn sync_a11y(&mut self, window: &mut Window) {
        self.window.sync_a11y(window);
    }
    fn drain_inputs(&mut self) -> Vec<InputKind> {
        self.window.drain_inputs()
    }
    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        self.window.drain_a11y_actions()
    }
    fn pump(&mut self) -> bool {
        let alive = self
            .event_loop
            .pump_events(&mut |ev| self.window.handle_ns_event(ev));
        self.window.poll_geometry_changes();
        alive
    }
    fn minimize(&mut self) {
        self.window.minimize();
    }
    fn toggle_maximize(&mut self) {
        self.window.toggle_maximize();
    }
    fn close(&mut self) {
        self.window.close();
    }
    fn wait_for_next_frame(&mut self, active: bool, timeout_ms: f64) {
        self.event_loop.wait_for_next_frame(active, timeout_ms);
    }
}

pub(crate) fn run_desktop<D: WindowDelegate>(
    config: WindowConfig,
    delegate: &mut D,
) -> Result<(), EngineError> {
    MacOsHost::create(&config)
        .map_err(EngineError::from)
        .and_then(|mut host| {
            WgpuRenderer::new_for_handles(
                host.window().raw_display_handle(),
                host.window().raw_window_handle(),
                host.size(),
                host.scale_factor(),
                BackendMode::Auto,
                true,
            )
            .map_err(EngineError::from)
            .and_then(|mut renderer| {
                DesktopApp::run_with_host(&mut host, &mut renderer, &config, delegate)
            })
        })
}

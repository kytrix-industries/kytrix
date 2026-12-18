use std::{
    ffi::c_void,
    ops::Range,
    ptr::NonNull,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use accesskit::TreeUpdate;
use bitflags::bitflags;
use parking_lot::Mutex;
use smallvec::SmallVec;
use smol_str::SmolStr;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

impl PointF {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SizeF {
    pub width: f32,
    pub height: f32,
}

impl SizeF {
    pub const ZERO: Self = Self {
        width: 0.0,
        height: 0.0,
    };

    pub const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub origin: PointF,
    pub size: SizeF,
}

impl RectF {
    pub const ZERO: Self = Self {
        origin: PointF::ZERO,
        size: SizeF::ZERO,
    };

    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            origin: PointF::new(x, y),
            size: SizeF::new(width, height),
        }
    }
}

pub fn normalize_scale(factor: f32) -> f32 {
    if factor.is_finite() && factor > 0.0 {
        factor.clamp(0.25, 16.0)
    } else {
        1.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowConfig {
    pub title: String,
    pub size: SizeF,
    pub min_size: Option<SizeF>,
    pub max_size: Option<SizeF>,
    pub resizable: bool,
    pub borderless_chrome: bool,
    pub dark_mode: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: String::from("kytrix"),
            size: SizeF::new(1280.0, 800.0),
            min_size: Some(SizeF::new(320.0, 240.0)),
            max_size: None,
            resizable: true,
            borderless_chrome: false,
            dark_mode: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChromeLayout {
    pub titlebar_height: i32,
    pub resize_border: i32,
    pub maximize_button_rect: Option<[i32; 4]>,
    pub drag_rects: Vec<[i32; 4]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CursorKind {
    #[default]
    Default,
    Pointer,
    Text,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    ResizeEw,
    ResizeNs,
    ResizeNwse,
    ResizeNesw,
    Crosshair,
    RowResize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CursorBitmap {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: f32,
    pub hotspot_y: f32,
    pub rgba_premul: Vec<u8>,
}

pub type CursorRasterizer = Arc<dyn Fn(CursorKind, u32) -> Option<CursorBitmap> + Send + Sync>;

pub type WakeFn = Arc<dyn Fn() + Send + Sync>;
pub type TaskFn = Box<dyn FnOnce() + Send + 'static>;

#[derive(Clone, Default)]
pub struct Dispatcher {
    inner: Arc<DispatcherInner>,
}

#[derive(Default)]
struct DispatcherInner {
    queue: Mutex<Vec<TaskFn>>,
    waker: Mutex<Option<WakeFn>>,
    pending_wake: AtomicBool,
}

impl Dispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attach_waker(&self, waker: WakeFn) {
        *self.inner.waker.lock() = Some(Arc::clone(&waker));
        if self.inner.pending_wake.swap(false, Ordering::SeqCst) {
            waker();
        }
    }

    pub fn detach_waker(&self) {
        *self.inner.waker.lock() = None;
    }

    pub fn post(&self, task: impl FnOnce() + Send + 'static) {
        self.inner.queue.lock().push(Box::new(task));
        self.wake();
    }

    pub fn wake(&self) {
        self.inner.pending_wake.store(true, Ordering::SeqCst);
        let waker = self.inner.waker.lock().clone();
        if let Some(w) = waker
            && self.inner.pending_wake.swap(false, Ordering::SeqCst)
        {
            w();
        }
    }

    pub fn run_pending(&self) -> usize {
        let tasks = std::mem::take(&mut *self.inner.queue.lock());
        let n = tasks.len();
        tasks.into_iter().for_each(|t| t());
        n
    }

    pub fn has_pending(&self) -> bool {
        !self.inner.queue.lock().is_empty()
    }
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Modifiers: u8 {
        const SHIFT = 1 << 0;
        const CTRL  = 1 << 1;
        const ALT   = 1 << 2;
        const META  = 1 << 3;
    }
}

impl Modifiers {
    pub fn primary_command(self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.contains(Self::META)
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.contains(Self::CTRL)
        }
    }
}

macro_rules! define_keycodes {
    ($($v:ident)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum KeyCode { $($v,)* Unknown(u32) }
    };
}

define_keycodes! {
    KeyA KeyB KeyC KeyD KeyE KeyF KeyG KeyH KeyI KeyJ KeyK KeyL KeyM
    KeyN KeyO KeyP KeyQ KeyR KeyS KeyT KeyU KeyV KeyW KeyX KeyY KeyZ
    Digit0 Digit1 Digit2 Digit3 Digit4 Digit5 Digit6 Digit7 Digit8 Digit9
    Enter Escape Backspace Tab Space Delete Insert Home End PageUp PageDown
    ArrowLeft ArrowRight ArrowUp ArrowDown
    ShiftLeft ShiftRight ControlLeft ControlRight AltLeft AltRight MetaLeft MetaRight
    F1 F2 F3 F4 F5 F6 F7 F8 F9 F10 F11 F12
    Minus Equal BracketLeft BracketRight Backslash Semicolon Quote Backquote Comma Period Slash
}

macro_rules! pub_enum {
    ($($name:ident { $($v:tt)* })*) => {
        $(#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub enum $name { $($v)* })*
    };
}

pub_enum! {
    KeyState { Down, Up }
    PointerButton { Primary, Secondary, Middle, Back, Forward, Other(u16) }
    ScrollPhase { Begin, Update, Momentum, End }
    ImeClauseKind { Raw, Target, Converted }
    Appearance { Light, Dark }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollDelta {
    Pixels(PointF),
    Lines { x: f32, y: f32 },
    Pages { x: f32, y: f32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImeClause {
    pub range: Range<usize>,
    pub kind: ImeClauseKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImePreedit {
    pub text: SmolStr,
    pub cursor: Option<Range<usize>>,
    pub clauses: SmallVec<[ImeClause; 4]>,
    pub replace_range: Option<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeEvent {
    Enabled,
    Disabled,
    Preedit(Box<ImePreedit>),
    Commit {
        text: SmolStr,
        replace_range: Option<Range<usize>>,
    },
    DeleteSurrounding {
        before_bytes: usize,
        after_bytes: usize,
    },
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorImeSnapshot {
    pub editor_id: u64,
    pub text: String,
    pub caret_rect: RectF,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WindowEvent {
    PointerMove {
        position: PointF,
        modifiers: Modifiers,
    },
    PointerEnter {
        position: PointF,
        modifiers: Modifiers,
    },
    PointerLeave,
    PointerDown {
        position: PointF,
        button: PointerButton,
        modifiers: Modifiers,
    },
    PointerUp {
        position: PointF,
        button: PointerButton,
        modifiers: Modifiers,
    },
    PointerCancel,
    Scroll {
        position: PointF,
        delta: ScrollDelta,
        phase: ScrollPhase,
        modifiers: Modifiers,
    },
    Key {
        code: KeyCode,
        state: KeyState,
        repeat: bool,
        text: Option<SmolStr>,
        modifiers: Modifiers,
    },
    Ime(ImeEvent),
    WindowResized {
        size: SizeF,
        scale: f32,
    },
    WindowScaleChanged {
        scale: f32,
    },
    WindowFocusChanged {
        focused: bool,
    },
    AppearanceChanged(Appearance),
    CloseRequested,
}

pub struct A11ySyncCallbacks<'a> {
    pub is_active: &'a mut dyn FnMut() -> bool,
    pub activate: &'a mut dyn FnMut(),
    pub deactivate: &'a mut dyn FnMut(),
    pub build_update: &'a mut dyn FnMut() -> Option<TreeUpdate>,
}

#[derive(Clone, Copy, Debug)]
pub struct Win32SurfaceHandle {
    pub hwnd: isize,
    pub flush_first_reveal: fn(),
}

pub type RawDrawableTakeFn = Arc<dyn Fn() -> Option<(NonNull<c_void>, f64)> + Send + Sync>;

#[derive(Clone)]
pub struct MacOsSurfaceHandle {
    pub layer_ptr: NonNull<c_void>,
    pub display_link_attached: Arc<AtomicBool>,
    pub take_drawable: RawDrawableTakeFn,
}

#[derive(Clone, Copy, Debug)]
pub struct WaylandSurfaceHandle {
    pub display_ptr: NonNull<c_void>,
    pub surface_ptr: NonNull<c_void>,
}

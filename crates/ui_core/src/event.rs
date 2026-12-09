use std::{ops::Range, time::Instant};

use bitflags::bitflags;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::math::{LogicalPoint, LogicalSize, ScaleFactor};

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
        if cfg!(target_os = "macos") {
            self.contains(Self::META)
        } else {
            self.contains(Self::CTRL)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyCode {
    KeyA,
    KeyB,
    KeyC,
    KeyD,
    KeyE,
    KeyF,
    KeyG,
    KeyH,
    KeyI,
    KeyJ,
    KeyK,
    KeyL,
    KeyM,
    KeyN,
    KeyO,
    KeyP,
    KeyQ,
    KeyR,
    KeyS,
    KeyT,
    KeyU,
    KeyV,
    KeyW,
    KeyX,
    KeyY,
    KeyZ,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Enter,
    Escape,
    Backspace,
    Tab,
    Space,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    ShiftLeft,
    ShiftRight,
    ControlLeft,
    ControlRight,
    AltLeft,
    AltRight,
    MetaLeft,
    MetaRight,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Backslash,
    Semicolon,
    Quote,
    Backquote,
    Comma,
    Period,
    Slash,
    Unknown(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyState {
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointerButton {
    Primary,
    Secondary,
    Middle,
    Back,
    Forward,
    Other(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScrollPhase {
    Begin,
    Update,
    Momentum,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollDelta {
    Pixels(LogicalPoint),
    Lines { x: f32, y: f32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct GestureFlags {
    pub begin: bool,
    pub update: bool,
    pub momentum: bool,
    pub end: bool,
    pub cancel: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GesturePhase {
    Begin,
    Update,
    Momentum,
    End,
    Cancel,
}

impl GestureFlags {
    pub fn phase(self) -> Option<GesturePhase> {
        if self.cancel {
            Some(GesturePhase::Cancel)
        } else if self.end {
            Some(GesturePhase::End)
        } else if self.begin {
            Some(GesturePhase::Begin)
        } else if self.momentum {
            Some(GesturePhase::Momentum)
        } else if self.update {
            Some(GesturePhase::Update)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImeClauseKind {
    Raw,
    Target,
    Converted,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Appearance {
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InputKind {
    PointerMove {
        position: LogicalPoint,
        modifiers: Modifiers,
    },
    PointerEnter {
        position: LogicalPoint,
        modifiers: Modifiers,
    },
    PointerLeave,
    PointerDown {
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
    },
    PointerUp {
        position: LogicalPoint,
        button: PointerButton,
        modifiers: Modifiers,
    },
    PointerCancel,
    Scroll {
        position: LogicalPoint,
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
        size: LogicalSize,
        scale: ScaleFactor,
    },
    WindowScaleChanged {
        scale: ScaleFactor,
    },
    WindowMoved {
        position: LogicalPoint,
    },
    WindowFocusChanged {
        focused: bool,
    },
    AppearanceChanged(Appearance),
    CloseRequested,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StampedInput {
    pub timestamp: Instant,
    pub kind: InputKind,
}

impl StampedInput {
    pub fn new(timestamp: Instant, kind: InputKind) -> Self {
        Self { timestamp, kind }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EventPhase {
    Capture,
    Target,
    Bubble,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    CloseRequested,
    Resized(LogicalSize, ScaleFactor),
    FocusChanged(bool),
    AppearanceChanged(Appearance),
    Input(StampedInput),
}

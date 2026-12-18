use smol_str::SmolStr;

use crate::math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor};

pub type Modifiers = platform_desktop_window::types::Modifiers;
pub type KeyCode = platform_desktop_window::types::KeyCode;
pub type KeyState = platform_desktop_window::types::KeyState;
pub type PointerButton = platform_desktop_window::types::PointerButton;
pub type ScrollPhase = platform_desktop_window::types::ScrollPhase;
pub type ImeClauseKind = platform_desktop_window::types::ImeClauseKind;
pub type ImeClause = platform_desktop_window::types::ImeClause;
pub type ImePreedit = platform_desktop_window::types::ImePreedit;
pub type ImeEvent = platform_desktop_window::types::ImeEvent;
pub type Appearance = platform_desktop_window::types::Appearance;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollDelta {
    Pixels(LogicalPoint),
    Lines { x: f32, y: f32 },
    Pages { x: f32, y: f32 },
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
    WindowFocusChanged {
        focused: bool,
    },
    AppearanceChanged(Appearance),
    CloseRequested,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditorImeSnapshot {
    pub editor_id: u64,
    pub text: String,
    pub caret_rect: LogicalRect,
}

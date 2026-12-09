use crate::{
    event::{
        ImeEvent, InputKind, KeyCode, KeyState, Modifiers, PointerButton, ScrollDelta, ScrollPhase,
    },
    math::{LogicalPoint, px},
};

#[derive(Clone, Copy, Debug)]
pub struct VirtualClock {
    now_s: f64,
}

impl Default for VirtualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualClock {
    pub const fn new() -> Self {
        Self { now_s: 0.0 }
    }

    pub const fn now_s(&self) -> f64 {
        self.now_s
    }

    pub fn advance_s(&mut self, dt_s: f64) -> f64 {
        let dt = if dt_s.is_finite() && dt_s > 0.0 {
            dt_s
        } else {
            0.0
        };
        self.now_s += dt;
        dt
    }

    pub fn advance_ms(&mut self, dt_ms: f64) -> f64 {
        self.advance_s(dt_ms / 1000.0)
    }
}

pub struct InputScript {
    events: Vec<InputKind>,
}

impl Default for InputScript {
    fn default() -> Self {
        Self::new()
    }
}

impl InputScript {
    pub fn new() -> Self {
        Self { events: Vec::new() }
    }

    pub fn pointer_move(mut self, x: f32, y: f32) -> Self {
        self.events.push(InputKind::PointerMove {
            position: LogicalPoint::new(px(x), px(y)),
            modifiers: Modifiers::default(),
        });
        self
    }

    pub fn click(mut self, x: f32, y: f32) -> Self {
        let pos = LogicalPoint::new(px(x), px(y));
        self.events.push(InputKind::PointerMove {
            position: pos,
            modifiers: Modifiers::default(),
        });
        self.events.push(InputKind::PointerDown {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::default(),
        });
        self.events.push(InputKind::PointerUp {
            position: pos,
            button: PointerButton::Primary,
            modifiers: Modifiers::default(),
        });
        self
    }

    pub fn scroll_px(mut self, x: f32, y: f32, dx: f32, dy: f32) -> Self {
        self.events.push(InputKind::Scroll {
            position: LogicalPoint::new(px(x), px(y)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(dx), px(dy))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::default(),
        });
        self
    }

    pub fn key_tap(mut self, code: KeyCode, modifiers: Modifiers) -> Self {
        self.events.push(InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            repeat: false,
            text: None,
        });
        self.events.push(InputKind::Key {
            code,
            state: KeyState::Up,
            modifiers,
            repeat: false,
            text: None,
        });
        self
    }

    pub fn ime(mut self, event: ImeEvent) -> Self {
        self.events.push(InputKind::Ime(event));
        self
    }

    pub fn into_events(self) -> Vec<InputKind> {
        self.events
    }
}

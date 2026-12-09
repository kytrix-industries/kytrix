use std::{cell::RefCell, rc::Rc};

use ui_core::{
    event::KeyCode,
    interaction::{EventPhase, Propagation, RoutedEvent},
    tree::NodeId,
};

use crate::kit::UiContext;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteractiveState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub selected: bool,
    pub disabled: bool,
    pub invalid: bool,
}

impl InteractiveState {
    pub const fn enabled() -> Self {
        Self {
            hovered: false,
            pressed: false,
            focused: false,
            selected: false,
            disabled: false,
            invalid: false,
        }
    }

    pub const fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn with_selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub const fn with_focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub const fn with_invalid(mut self, invalid: bool) -> Self {
        self.invalid = invalid;
        self
    }
}

pub fn wire_click_handler(
    ctx: &mut UiContext<'_>,
    node: NodeId,
    disabled: bool,
    on_activate: impl FnMut() + 'static,
) {
    if disabled {
        return;
    }
    let cb: Rc<RefCell<dyn FnMut()>> = Rc::new(RefCell::new(on_activate));
    for phase in [EventPhase::Target, EventPhase::Bubble] {
        let cb_clone = Rc::clone(&cb);
        ctx.window
            .interaction
            .on_event(node, phase, move |ev| match ev.event {
                RoutedEvent::Click { .. } => {
                    (cb_clone.borrow_mut())();
                    Propagation::Stop
                }
                RoutedEvent::KeyDown {
                    key: KeyCode::Enter | KeyCode::Space,
                    repeat: false,
                    ..
                } => {
                    (cb_clone.borrow_mut())();
                    Propagation::Stop
                }
                _ => Propagation::Continue,
            });
    }
}

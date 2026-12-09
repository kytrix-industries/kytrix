use bitflags::bitflags;

use super::arena::NodeId;

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct DirtyFlags: u16 {
        const BIND_STYLE    = 1 << 0;
        const BIND_TEXT     = 1 << 1;
        const BIND_CHART    = 1 << 2;
        const BIND_A11Y     = 1 << 3;
        const STYLE_CASCADE = 1 << 4;
        const LAYOUT        = 1 << 5;
        const TEXT_SHAPE    = 1 << 6;
        const TEXT_LAYOUT   = 1 << 7;
        const PAINT         = 1 << 8;
        const A11Y          = 1 << 9;
        const TRANSFORM     = 1 << 10;
        const SCROLL        = 1 << 11;
        const POPUP         = 1 << 12;
    }
}

#[derive(Default)]
pub struct DirtyQueues {
    pub style_cascade: Vec<NodeId>,
    pub layout_roots: Vec<NodeId>,
    pub text_shape: Vec<NodeId>,
    pub text_layout: Vec<NodeId>,
    pub a11y: Vec<NodeId>,
    pub paint_dirty: bool,
    pub layout_dirty: bool,
    pub a11y_full_rebuild: bool,
}

impl DirtyQueues {
    pub fn new() -> Self {
        Self {
            style_cascade: Vec::with_capacity(64),
            layout_roots: Vec::with_capacity(32),
            text_shape: Vec::with_capacity(64),
            text_layout: Vec::with_capacity(64),
            a11y: Vec::with_capacity(64),
            paint_dirty: true,
            layout_dirty: true,
            a11y_full_rebuild: true,
        }
    }

    pub fn clear_all(&mut self) {
        self.style_cascade.clear();
        self.layout_roots.clear();
        self.text_shape.clear();
        self.text_layout.clear();
        self.a11y.clear();
        self.paint_dirty = false;
        self.layout_dirty = false;
    }
}

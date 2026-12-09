use crate::style::Cursor;

#[derive(Clone, Copy, Debug)]
pub struct WaylandCursorState {
    pub cursor: Cursor,
    pub buffer_scale: i32,
}

impl Default for WaylandCursorState {
    fn default() -> Self {
        Self {
            cursor: Cursor::Default,
            buffer_scale: 1,
        }
    }
}

impl WaylandCursorState {
    pub fn set_scale_120(&mut self, scale_120: u32) {
        self.buffer_scale = ((scale_120.max(120) + 119) / 120) as i32;
    }

    pub fn shape_name(&self) -> &'static str {
        match self.cursor {
            Cursor::Default => "default",
            Cursor::Pointer => "pointer",
            Cursor::Text => "text",
            Cursor::Move => "move",
            Cursor::Grab => "grab",
            Cursor::Grabbing => "grabbing",
            Cursor::NotAllowed => "not-allowed",
            Cursor::ResizeEw => "ew-resize",
            Cursor::ResizeNs => "ns-resize",
            Cursor::ResizeNwse => "nwse-resize",
            Cursor::ResizeNesw => "nesw-resize",
            Cursor::Crosshair => "crosshair",
        }
    }
}

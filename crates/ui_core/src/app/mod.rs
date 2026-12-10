pub mod frame;
pub mod hud;
pub mod pacer;

pub use frame::{EditorOp, EditorOpQueue, FrameOutcome, Window};
pub use hud::DebugHud;
pub use pacer::{FramePacer, PacerStats};

use crate::{
    math::{LogicalSize, ScaleFactor},
    reactive::ReactiveRuntime,
    resources::ResourceManager,
    text::{GlyphAtlas, TextShaper},
    tree::WindowId,
};

struct WindowSlot {
    generation: u32,
    window: Option<Window>,
}

pub struct App {
    pub reactive: ReactiveRuntime,
    pub shaper: TextShaper,
    pub atlas: GlyphAtlas,
    pub resources: ResourceManager,
    windows: Vec<WindowSlot>,
    free_windows: Vec<u32>,
    round_robin_cursor: usize,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self {
            reactive: ReactiveRuntime::new(),
            shaper: TextShaper::new(),
            atlas: GlyphAtlas::default(),
            resources: ResourceManager::default(),
            windows: Vec::with_capacity(4),
            free_windows: Vec::new(),
            round_robin_cursor: 0,
        }
    }

    pub fn create_window(
        &mut self,
        title: impl Into<String>,
        viewport: LogicalSize,
        scale: ScaleFactor,
    ) -> WindowId {
        if let Some(idx) = self.free_windows.pop() {
            let slot = &mut self.windows[idx as usize];
            let id = WindowId::new(idx, slot.generation);
            slot.window = Some(Window::new(id, title, viewport, scale));
            id
        } else {
            let idx = self.windows.len() as u32;
            let generation = 1;
            let id = WindowId::new(idx, generation);
            self.windows.push(WindowSlot {
                generation,
                window: Some(Window::new(id, title, viewport, scale)),
            });
            id
        }
    }

    pub fn close_window(&mut self, id: WindowId) -> bool {
        let Some(slot) = self.windows.get_mut(id.index() as usize) else {
            return false;
        };
        if slot.generation != id.generation() || slot.window.is_none() {
            return false;
        }
        slot.window = None;
        slot.generation = slot.generation.wrapping_add(1).max(1);
        self.free_windows.push(id.index());
        true
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        let slot = self.windows.get(id.index() as usize)?;
        (slot.generation == id.generation())
            .then_some(slot.window.as_ref())
            .flatten()
    }

    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        let slot = self.windows.get_mut(id.index() as usize)?;
        (slot.generation == id.generation())
            .then_some(slot.window.as_mut())
            .flatten()
    }

    pub fn window_and_reactive_mut(
        &mut self,
        id: WindowId,
    ) -> Option<(&mut Window, &mut ReactiveRuntime)> {
        let slot = self.windows.get_mut(id.index() as usize)?;
        let window = (slot.generation == id.generation())
            .then_some(slot.window.as_mut())
            .flatten()?;
        Some((window, &mut self.reactive))
    }

    pub fn window_ids(&self) -> Vec<WindowId> {
        self.windows
            .iter()
            .filter_map(|s| s.window.as_ref().map(|w| w.id))
            .collect()
    }

    pub fn window_count(&self) -> usize {
        self.windows.iter().filter(|s| s.window.is_some()).count()
    }

    pub fn next_fair_window(&mut self) -> Option<WindowId> {
        let ids = self.window_ids();
        if ids.is_empty() {
            return None;
        }
        for step in 0..ids.len() {
            let idx = (self.round_robin_cursor + step) % ids.len();
            let id = ids[idx];
            if self.window(id).is_some_and(Window::needs_work) {
                self.round_robin_cursor = (idx + 1) % ids.len();
                return Some(id);
            }
        }
        None
    }

    pub fn step_window_with(
        &mut self,
        id: WindowId,
        now_s: f64,
        dt_s: f64,
        renderer: &mut dyn crate::render::RendererBackend,
    ) -> Result<FrameOutcome, crate::error::RenderError> {
        let slot = self
            .windows
            .get_mut(id.index() as usize)
            .ok_or_else(|| crate::error::RenderError::Surface("invalid window id".into()))?;
        if slot.generation != id.generation() {
            return Err(crate::error::RenderError::Surface("stale window id".into()));
        }
        let window = slot
            .window
            .as_mut()
            .ok_or_else(|| crate::error::RenderError::Surface("closed window".into()))?;
        self.resources
            .begin_frame(window.frame_index + 1, renderer.completed_fence());
        window.step_frame(now_s, dt_s, &mut self.shaper, &mut self.atlas, renderer)
    }
}

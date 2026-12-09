pub mod driver;
pub mod inspect;
pub mod snapshot;

use std::path::Path;

use ahash::AHashMap;
pub use driver::{InputScript, VirtualClock};
pub use inspect::{DomDumpNode, dump_dom_nodes, format_dom_dump};
pub use snapshot::{compare_snapshots, load_snapshot_png, save_snapshot_png};

use crate::{
    app::{App, FrameOutcome, Window},
    error::RenderError,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    interaction::DispatchOutcome,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    render::{CpuReferenceRenderer, RendererBackend, RgbaImage, WgpuBackendMode, WgpuRenderer},
    tree::WindowId,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeadlessBackend {
    #[default]
    CpuReference,
    WgpuSoftware,
    WgpuHardware,
    WgpuAuto,
}

pub struct HeadlessApp {
    pub app: App,
    pub clock: VirtualClock,
    backend_kind: HeadlessBackend,
    renderers: AHashMap<WindowId, Box<dyn RendererBackend>>,
}

impl HeadlessApp {
    pub fn new(backend_kind: HeadlessBackend) -> Self {
        Self {
            app: App::new(),
            clock: VirtualClock::new(),
            backend_kind,
            renderers: AHashMap::new(),
        }
    }

    pub fn backend_kind(&self) -> HeadlessBackend {
        self.backend_kind
    }

    pub fn create_window(
        &mut self,
        title: impl Into<String>,
        viewport: LogicalSize,
        scale: ScaleFactor,
    ) -> Result<WindowId, RenderError> {
        let id = self.app.create_window(title, viewport, scale);
        let vp_px = self
            .app
            .window(id)
            .map(Window::viewport_px)
            .unwrap_or([1, 1]);
        let renderer = create_headless_renderer(self.backend_kind, vp_px[0], vp_px[1])?;
        self.renderers.insert(id, renderer);
        Ok(id)
    }

    pub fn close_window(&mut self, id: WindowId) -> bool {
        self.renderers.remove(&id);
        self.app.close_window(id)
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.app.window(id)
    }

    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.app.window_mut(id)
    }

    pub fn resize_window(&mut self, id: WindowId, viewport: LogicalSize, scale: ScaleFactor) {
        if let Some(w) = self.app.window_mut(id) {
            w.resize(viewport, scale);
        }
    }

    pub fn inject_input(&mut self, id: WindowId, input: InputKind) -> DispatchOutcome {
        self.app
            .window_mut(id)
            .map_or_else(DispatchOutcome::default, |w| w.handle_input(&input))
    }

    pub fn inject_script(&mut self, id: WindowId, script: InputScript) -> Vec<DispatchOutcome> {
        script
            .into_events()
            .into_iter()
            .map(|ev| self.inject_input(id, ev))
            .collect()
    }

    pub fn click(&mut self, id: WindowId, x: f32, y: f32) -> DispatchOutcome {
        let pos = LogicalPoint::new(px(x), px(y));
        self.inject_input(
            id,
            InputKind::PointerMove {
                position: pos,
                modifiers: Modifiers::default(),
            },
        );
        self.inject_input(
            id,
            InputKind::PointerDown {
                position: pos,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        );
        self.inject_input(
            id,
            InputKind::PointerUp {
                position: pos,
                button: PointerButton::Primary,
                modifiers: Modifiers::default(),
            },
        )
    }

    pub fn key_tap(
        &mut self,
        id: WindowId,
        code: KeyCode,
        modifiers: Modifiers,
    ) -> DispatchOutcome {
        let down = self.inject_input(
            id,
            InputKind::Key {
                code,
                state: KeyState::Down,
                modifiers,
                repeat: false,
                text: None,
            },
        );
        self.inject_input(
            id,
            InputKind::Key {
                code,
                state: KeyState::Up,
                modifiers,
                repeat: false,
                text: None,
            },
        );
        down
    }

    pub fn step_window(&mut self, id: WindowId, dt_ms: f64) -> Result<FrameOutcome, RenderError> {
        let dt_s = self.clock.advance_ms(dt_ms);
        let now_s = self.clock.now_s();
        let renderer = self
            .renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Surface("unknown headless window".into()))?;
        self.app
            .step_window_with(id, now_s, dt_s, renderer.as_mut())
    }

    pub fn run_frames(
        &mut self,
        id: WindowId,
        count: usize,
        dt_ms: f64,
    ) -> Result<Vec<FrameOutcome>, RenderError> {
        let mut outcomes = Vec::with_capacity(count);
        for _ in 0..count {
            outcomes.push(self.step_window(id, dt_ms)?);
        }
        Ok(outcomes)
    }

    pub fn readback(&mut self, id: WindowId) -> Result<RgbaImage, RenderError> {
        let renderer = self
            .renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Readback("unknown headless window".into()))?;
        renderer.readback()
    }

    pub fn render_and_save_png(
        &mut self,
        id: WindowId,
        path: impl AsRef<Path>,
    ) -> Result<RgbaImage, RenderError> {
        let _ = self.step_window(id, 16.666)?;
        let img = self.readback(id)?;
        save_snapshot_png(&img, path)?;
        Ok(img)
    }

    pub fn build_a11y_update(&mut self, id: WindowId) -> Option<accesskit::TreeUpdate> {
        let w = self.app.window_mut(id)?;
        w.a11y.activate();
        w.a11y
            .build_update(&w.tree, &w.texts, &w.scroll, &w.interaction.focus)
    }

    pub fn dump_dom(&self, id: WindowId) -> String {
        self.app
            .window(id)
            .map_or_else(String::new, format_dom_dump)
    }
}

fn create_headless_renderer(
    kind: HeadlessBackend,
    width: u32,
    height: u32,
) -> Result<Box<dyn RendererBackend>, RenderError> {
    match kind {
        HeadlessBackend::CpuReference => Ok(Box::new(CpuReferenceRenderer::new(width, height))),
        HeadlessBackend::WgpuSoftware => Ok(Box::new(WgpuRenderer::new_headless(
            width,
            height,
            WgpuBackendMode::Software,
        )?)),
        HeadlessBackend::WgpuHardware => Ok(Box::new(WgpuRenderer::new_headless(
            width,
            height,
            WgpuBackendMode::Hardware,
        )?)),
        HeadlessBackend::WgpuAuto => Ok(Box::new(WgpuRenderer::new_headless(
            width,
            height,
            WgpuBackendMode::Auto,
        )?)),
    }
}

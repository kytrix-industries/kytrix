use ahash::AHashMap;

use crate::{
    app::{App, FrameOutcome, Window},
    error::RenderError,
    event::{InputKind, KeyCode, KeyState, Modifiers, PointerButton},
    interaction::DispatchOutcome,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    render::{
        types::{RendererBackend, RgbaImage},
        wgpu_backend::{WgpuBackendMode, WgpuRenderer},
    },
    tree::{NodeId, NodeKind, WindowId},
};

#[derive(Clone, Debug)]
pub struct DomDumpNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub depth: usize,
    pub kind: &'static str,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub visible: bool,
    pub z_index: i32,
    pub a11y_role: Option<accesskit::Role>,
    pub a11y_label: Option<String>,
    pub text: Option<String>,
}

pub fn dump_dom_nodes(window: &Window) -> Vec<DomDumpNode> {
    let mut out = Vec::new();
    collect_node(window, window.tree.root(), None, 0, true, &mut out);
    out
}

fn collect_node(
    w: &Window,
    node: NodeId,
    parent: Option<NodeId>,
    depth: usize,
    pvis: bool,
    out: &mut Vec<DomDumpNode>,
) {
    let kind = match w.tree.kind(node).unwrap_or(NodeKind::Box) {
        NodeKind::Box => "Box",
        NodeKind::Text(_) => "Text",
        NodeKind::Image(_) => "Image",
        NodeKind::Chart(_) => "Chart",
    };
    let g = w.tree.geometry(node).unwrap_or_default().world_rect;
    let visible = pvis
        && w.tree
            .layout_style(node)
            .is_none_or(|s| s.taffy.display != taffy::style::Display::None)
        && w.tree.visual_style(node).is_none_or(|v| v.opacity > 0.001)
        && w.tree.inherited_style(node).is_none_or(|s| s.visible);
    let rare = w.tree.rare(node);
    out.push(DomDumpNode {
        id: node,
        parent,
        depth,
        kind,
        x: g.origin.x.0,
        y: g.origin.y.0,
        width: g.size.width.0,
        height: g.size.height.0,
        visible,
        z_index: rare.map_or(0, |r| r.z_index),
        a11y_role: rare.and_then(|r| r.a11y_role),
        a11y_label: rare
            .and_then(|r| r.a11y_label.as_ref())
            .map(ToString::to_string),
        text: w.texts.get(node).map(|t| t.text.to_string()),
    });
    for &c in w.tree.children_slice(node) {
        collect_node(w, c, Some(node), depth + 1, visible, out);
    }
}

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
    now_s: f64,
    backend_kind: HeadlessBackend,
    renderers: AHashMap<WindowId, WgpuRenderer>,
}

impl HeadlessApp {
    pub fn new(backend_kind: HeadlessBackend) -> Self {
        Self {
            app: App::new(),
            now_s: 0.0,
            backend_kind,
            renderers: AHashMap::new(),
        }
    }
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.app.window(id)
    }
    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.app.window_mut(id)
    }
    pub fn batch_rebuilds(&self, id: WindowId) -> u64 {
        self.renderers
            .get(&id)
            .map_or(0, WgpuRenderer::batch_rebuilds)
    }
    pub fn create_window(
        &mut self,
        title: impl Into<String>,
        vp: LogicalSize,
        scale: ScaleFactor,
    ) -> Result<WindowId, RenderError> {
        let id = self.app.create_window(title, vp, scale);
        let [w, h] = self.app.window(id).map_or([1, 1], Window::viewport_px);
        let res = match self.backend_kind {
            HeadlessBackend::CpuReference => {
                WgpuRenderer::new_headless(w, h, WgpuBackendMode::Software)
                    .or_else(|_| WgpuRenderer::new_headless(w, h, WgpuBackendMode::Auto))
            }
            HeadlessBackend::WgpuSoftware => {
                WgpuRenderer::new_headless(w, h, WgpuBackendMode::Software)
            }
            HeadlessBackend::WgpuHardware => {
                WgpuRenderer::new_headless(w, h, WgpuBackendMode::Hardware)
            }
            HeadlessBackend::WgpuAuto => WgpuRenderer::new_headless(w, h, WgpuBackendMode::Auto),
        };
        match res {
            Ok(r) => {
                self.renderers.insert(id, r);
                Ok(id)
            }
            Err(e) => {
                self.app.close_window(id);
                Err(e)
            }
        }
    }
    pub fn close_window(&mut self, id: WindowId) -> bool {
        self.renderers.remove(&id);
        self.app.close_window(id)
    }
    pub fn resize_window(&mut self, id: WindowId, vp: LogicalSize, scale: ScaleFactor) {
        if let Some(w) = self.app.window_mut(id) {
            w.resize(vp, scale);
        }
    }
    pub fn inject_input(&mut self, id: WindowId, input: InputKind) -> DispatchOutcome {
        self.app
            .window_mut(id)
            .map_or_else(DispatchOutcome::default, |w| w.handle_input(&input))
    }
    pub fn click(&mut self, id: WindowId, x: f32, y: f32) -> DispatchOutcome {
        let (position, modifiers, button) = (
            LogicalPoint::new(px(x), px(y)),
            Modifiers::default(),
            PointerButton::Primary,
        );
        self.inject_input(
            id,
            InputKind::PointerMove {
                position,
                modifiers,
            },
        );
        self.inject_input(
            id,
            InputKind::PointerDown {
                position,
                button,
                modifiers,
            },
        );
        self.inject_input(
            id,
            InputKind::PointerUp {
                position,
                button,
                modifiers,
            },
        )
    }
    pub fn key_tap(
        &mut self,
        id: WindowId,
        code: KeyCode,
        modifiers: Modifiers,
    ) -> DispatchOutcome {
        let mk = |state| InputKind::Key {
            code,
            state,
            modifiers,
            repeat: false,
            text: None,
        };
        let down = self.inject_input(id, mk(KeyState::Down));
        self.inject_input(id, mk(KeyState::Up));
        down
    }
    pub fn step_window(&mut self, id: WindowId, dt_ms: f64) -> Result<FrameOutcome, RenderError> {
        let dt_s = if dt_ms.is_finite() && dt_ms > 0.0 {
            dt_ms / 1000.0
        } else {
            0.0
        };
        self.now_s += dt_s;
        let r = self
            .renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Surface("unknown headless window".into()))?;
        self.app.step_window_with(id, self.now_s, dt_s, r)
    }
    pub fn readback(&mut self, id: WindowId) -> Result<RgbaImage, RenderError> {
        self.renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Readback("unknown headless window".into()))?
            .readback()
    }
}

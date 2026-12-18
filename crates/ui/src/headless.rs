use std::ops::Range;

use accesskit::{ActionRequest, Role, Toggled, TreeUpdate};
use ahash::AHashMap;
use platform_clipboard::api::MemoryClipboard;
use smallvec::SmallVec;
use smol_str::SmolStr;

use crate::{
    animation::NodeMotionSnapshot,
    app::{App, FrameOutcome, Window},
    color::Color,
    error::RenderError,
    event::{
        EditorImeSnapshot, ImeClause, ImeEvent, ImePreedit, InputKind, KeyCode, KeyState,
        Modifiers, PointerButton, ScrollDelta, ScrollPhase,
    },
    interaction::DispatchOutcome,
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    render::{
        bridge::NativeRenderer,
        types::{BackendMode, RendererBackend},
    },
    tree::{NodeId, NodeKind, WindowId},
};

#[cfg(target_os = "windows")]
pub(crate) type HeadlessRenderer =
    NativeRenderer<platform_desktop_render::windows::renderer::D3d12Renderer>;
#[cfg(target_os = "macos")]
pub(crate) type HeadlessRenderer =
    NativeRenderer<platform_desktop_render::macos::renderer::MetalRenderer>;
#[cfg(target_os = "linux")]
pub(crate) type HeadlessRenderer =
    NativeRenderer<platform_desktop_render::linux::renderer::WgpuRenderer>;

pub type GpuTelemetry = platform_desktop_render::packet::GpuTelemetry;
pub type RenderStats = platform_desktop_render::packet::RenderStats;
pub type ImageDiffMetrics = platform_desktop_render::packet::ImageDiffMetrics;
pub type RegionStats = platform_desktop_render::packet::RegionStats;
pub type RgbaImage = platform_desktop_render::packet::RgbaImage;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneSnapshot {
    pub generation: u64,
    pub viewport_px: [u32; 2],
    pub clear_color: Color,
    pub clip_count: usize,
    pub quad_count: usize,
    pub tex_quad_count: usize,
    pub chart_count: usize,
    pub image_count: usize,
    pub backdrop_blur_count: usize,
    pub brand_loader_count: usize,
    pub batch_item_count: usize,
    pub batch_rebuilds: u64,
    pub last_render_stats: RenderStats,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImeSnapshot {
    pub editor: EditorImeSnapshot,
    pub preedit_text: Option<String>,
    pub has_preedit: bool,
}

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
    pub focused: bool,
    pub hovered: bool,
    pub a11y_role: Option<Role>,
    pub a11y_label: Option<String>,
    pub a11y_value: Option<String>,
    pub a11y_toggled: Option<Toggled>,
    pub a11y_expanded: Option<bool>,
    pub a11y_selected: Option<bool>,
    pub a11y_modal: bool,
    pub a11y_numeric: Option<(f64, f64, f64)>,
    pub text: Option<String>,
}

pub fn dump_dom_nodes(window: &Window) -> Vec<DomDumpNode> {
    let mut out = Vec::new();
    collect_node(window, window.root(), None, 0, true, &mut out);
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
    let tree = w.tree();
    let kind = match tree.kind(node).unwrap_or(NodeKind::Box) {
        NodeKind::Box => "Box",
        NodeKind::Text(_) => "Text",
        NodeKind::Image(_) => "Image",
        NodeKind::Chart(_) => "Chart",
        NodeKind::BrandLoader => "BrandLoader",
    };
    let geom = tree.geometry(node).unwrap_or_default();
    let g = geom.world_rect;
    let visible = pvis
        && !geom.overflow_hidden
        && tree
            .layout_style(node)
            .is_none_or(|s| s.taffy.display != taffy::style::Display::None)
        && tree.visual_style(node).is_none_or(|v| v.opacity > 0.001)
        && tree.inherited_style(node).is_none_or(|s| s.visible);
    let rare = tree.rare(node);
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
        focused: w.focused_node() == Some(node),
        hovered: w.is_hovered(node),
        a11y_role: rare.and_then(|r| r.a11y_role),
        a11y_label: rare
            .and_then(|r| r.a11y_label.as_ref())
            .map(ToString::to_string),
        a11y_value: rare
            .and_then(|r| r.a11y_value.as_ref())
            .map(ToString::to_string),
        a11y_toggled: rare.and_then(|r| r.a11y_toggled),
        a11y_expanded: rare.and_then(|r| r.a11y_expanded),
        a11y_selected: rare.and_then(|r| r.a11y_selected),
        a11y_modal: rare.is_some_and(|r| r.a11y_modal),
        a11y_numeric: rare.and_then(|r| r.a11y_numeric),
        text: w.text(node).map(ToString::to_string),
    });
    for &c in tree.children_slice(node) {
        collect_node(w, c, Some(node), depth + 1, visible, out);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HeadlessBackend {
    #[default]
    Auto,
    Software,
    Hardware,
}

pub struct HeadlessApp {
    app: App,
    now_s: f64,
    backend_kind: HeadlessBackend,
    renderers: AHashMap<WindowId, HeadlessRenderer>,
}

impl Default for HeadlessApp {
    fn default() -> Self {
        Self::new(HeadlessBackend::Auto)
    }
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
    pub fn clock_s(&self) -> f64 {
        self.now_s
    }
    pub fn app(&self) -> &App {
        &self.app
    }
    pub fn app_mut(&mut self) -> &mut App {
        &mut self.app
    }
    pub fn reactive(&self) -> &ReactiveRuntime {
        self.app.reactive()
    }
    pub fn reactive_mut(&mut self) -> &mut ReactiveRuntime {
        self.app.reactive_mut()
    }
    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.app.window(id)
    }
    pub fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.app.window_mut(id)
    }
    pub fn window_and_reactive_mut(
        &mut self,
        id: WindowId,
    ) -> Option<(&mut Window, &mut ReactiveRuntime)> {
        self.app.window_and_reactive_mut(id)
    }
    pub fn batch_rebuilds(&self, id: WindowId) -> u64 {
        self.renderers
            .get(&id)
            .map_or(0, HeadlessRenderer::batch_rebuilds)
    }
    pub fn kawase_pass_count(&self, id: WindowId) -> u64 {
        self.renderers
            .get(&id)
            .map_or(0, HeadlessRenderer::kawase_pass_count)
    }
    pub fn gpu_telemetry(&self, id: WindowId) -> Option<GpuTelemetry> {
        self.renderers.get(&id).map(HeadlessRenderer::gpu_telemetry)
    }
    pub fn trim_idle_resources(&mut self, id: WindowId) -> Result<(), RenderError> {
        self.renderers
            .get_mut(&id)
            .map_or(Ok(()), RendererBackend::trim_idle_resources)
    }
    pub fn create_window(
        &mut self,
        title: impl Into<String>,
        vp: LogicalSize,
        scale: ScaleFactor,
    ) -> Result<WindowId, RenderError> {
        self.create_window_inner(title.into(), vp, scale)
    }

    fn create_window_inner(
        &mut self,
        title: String,
        vp: LogicalSize,
        scale: ScaleFactor,
    ) -> Result<WindowId, RenderError> {
        let id = self.app.create_window(title, vp, scale);
        let [w, h] = self.app.window(id).map_or([1, 1], Window::viewport_px);
        let mode = match self.backend_kind {
            HeadlessBackend::Auto => BackendMode::Auto,
            HeadlessBackend::Software => BackendMode::Software,
            HeadlessBackend::Hardware => BackendMode::Hardware,
        };
        self.attach_renderer(id, HeadlessRenderer::new_headless(w, h, mode))
    }
    pub(crate) fn attach_renderer(
        &mut self,
        id: WindowId,
        res: Result<HeadlessRenderer, RenderError>,
    ) -> Result<WindowId, RenderError> {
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
    pub fn scroll(&mut self, id: WindowId, x: f32, y: f32, dx: f32, dy: f32) -> DispatchOutcome {
        self.inject_input(
            id,
            InputKind::Scroll {
                position: LogicalPoint::new(px(x), px(y)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(dx), px(dy))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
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
    pub fn type_text(&mut self, id: WindowId, text: &str) -> DispatchOutcome {
        let mut last = DispatchOutcome::default();
        for ch in text.chars() {
            let mut buf = [0u8; 4];
            let s = SmolStr::new(ch.encode_utf8(&mut buf));
            last = self.inject_input(
                id,
                InputKind::Key {
                    code: KeyCode::Unknown(0),
                    state: KeyState::Down,
                    repeat: false,
                    text: Some(s),
                    modifiers: Modifiers::empty(),
                },
            );
        }
        last
    }
    pub fn ime_enable(&mut self, id: WindowId) -> DispatchOutcome {
        self.inject_input(id, InputKind::Ime(ImeEvent::Enabled))
    }
    pub fn ime_disable(&mut self, id: WindowId) -> DispatchOutcome {
        self.inject_input(id, InputKind::Ime(ImeEvent::Disabled))
    }
    pub fn ime_preedit(
        &mut self,
        id: WindowId,
        text: impl Into<SmolStr>,
        cursor: Option<Range<usize>>,
        clauses: SmallVec<[ImeClause; 4]>,
        replace_range: Option<Range<usize>>,
    ) -> DispatchOutcome {
        self.inject_input(
            id,
            InputKind::Ime(ImeEvent::Preedit(Box::new(ImePreedit {
                text: text.into(),
                cursor,
                clauses,
                replace_range,
            }))),
        )
    }
    pub fn ime_commit(
        &mut self,
        id: WindowId,
        text: impl Into<SmolStr>,
        replace_range: Option<Range<usize>>,
    ) -> DispatchOutcome {
        self.inject_input(
            id,
            InputKind::Ime(ImeEvent::Commit {
                text: text.into(),
                replace_range,
            }),
        )
    }
    pub fn ime_delete_surrounding(
        &mut self,
        id: WindowId,
        before_bytes: usize,
        after_bytes: usize,
    ) -> DispatchOutcome {
        self.inject_input(
            id,
            InputKind::Ime(ImeEvent::DeleteSurrounding {
                before_bytes,
                after_bytes,
            }),
        )
    }
    pub fn ime_cancel(&mut self, id: WindowId) -> DispatchOutcome {
        self.inject_input(id, InputKind::Ime(ImeEvent::Cancel))
    }
    pub fn ime_snapshot(&self, id: WindowId) -> Option<ImeSnapshot> {
        let w = self.app.window(id)?;
        let editor = w.focused_editor_ime_snapshot()?;
        let focused = w.focused_node().expect("focused editor node");
        let ed = w.editors().get(&focused).expect("focused editor");
        let preedit_text = ed.ime.preedit.as_ref().map(|p| p.text.to_string());
        let has_preedit = preedit_text.is_some();
        Some(ImeSnapshot {
            editor,
            preedit_text,
            has_preedit,
        })
    }
    pub fn activate_a11y(&mut self, id: WindowId) {
        if let Some(w) = self.app.window_mut(id) {
            w.activate_a11y();
        }
    }
    pub fn deactivate_a11y(&mut self, id: WindowId) {
        if let Some(w) = self.app.window_mut(id) {
            w.deactivate_a11y();
        }
    }
    pub fn take_a11y_update(&mut self, id: WindowId) -> Option<TreeUpdate> {
        self.app.window_mut(id)?.build_a11y_update()
    }
    pub fn dispatch_a11y_action(&mut self, id: WindowId, request: ActionRequest) -> bool {
        self.app
            .window_mut(id)
            .is_some_and(|w| w.handle_a11y_action(request))
    }
    pub fn sample_motion(&self, id: WindowId, node: NodeId) -> Option<NodeMotionSnapshot> {
        let w = self.app.window(id)?;
        Some(w.node_motion(node))
    }
    pub fn inspect_scene(&self, id: WindowId) -> Option<SceneSnapshot> {
        let w = self.app.window(id)?;
        let dl = w.display_list();
        Some(SceneSnapshot {
            generation: dl.generation,
            viewport_px: dl.viewport_px,
            clear_color: dl.clear_color,
            clip_count: dl.clips.len(),
            quad_count: dl.quads.len(),
            tex_quad_count: dl.tex_quads.len(),
            chart_count: dl.charts.len(),
            image_count: dl.images.len(),
            backdrop_blur_count: dl.backdrop_blurs.len(),
            brand_loader_count: dl.brand_loaders.len(),
            batch_item_count: dl.items.len(),
            batch_rebuilds: self.batch_rebuilds(id),
            last_render_stats: w.last_render_stats(),
        })
    }
    pub fn dump_dom(&self, id: WindowId) -> Vec<DomDumpNode> {
        self.app.window(id).map_or_else(Vec::new, dump_dom_nodes)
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
    pub fn step_until_idle(
        &mut self,
        id: WindowId,
        dt_ms: f64,
        max_frames: usize,
    ) -> Result<Vec<FrameOutcome>, RenderError> {
        let mut out = Vec::new();
        for _ in 0..max_frames.max(1) {
            let f = self.step_window(id, dt_ms)?;
            let idle = f.idle;
            out.push(f);
            if idle {
                break;
            }
        }
        Ok(out)
    }
    pub fn advance_to(
        &mut self,
        id: WindowId,
        target_s: f64,
        step_ms: f64,
    ) -> Result<FrameOutcome, RenderError> {
        let step_s = if step_ms.is_finite() && step_ms > 0.0 {
            step_ms / 1000.0
        } else {
            1.0 / 60.0
        };
        let mut last = FrameOutcome::default();
        if !target_s.is_finite() || target_s <= self.now_s {
            return self.step_window(id, 0.0);
        }
        while self.now_s + 1e-9 < target_s {
            let rem_s = (target_s - self.now_s).min(step_s);
            last = self.step_window(id, rem_s * 1000.0)?;
        }
        Ok(last)
    }
    pub fn window_scale(&self, id: WindowId) -> Option<ScaleFactor> {
        self.app.window(id).map(Window::scale)
    }
    pub fn focused_node(&self, id: WindowId) -> Option<NodeId> {
        self.app.window(id).and_then(Window::focused_node)
    }
    pub fn focus_visible(&self, id: WindowId) -> bool {
        self.app.window(id).is_some_and(Window::focus_visible)
    }
    pub fn focus_trap_depth(&self, id: WindowId) -> usize {
        self.app.window(id).map_or(0, Window::focus_trap_depth)
    }
    pub fn active_focus_trap(&self, id: WindowId) -> Option<NodeId> {
        self.app.window(id).and_then(Window::active_focus_trap)
    }
    pub fn open_overlay_count(&self, id: WindowId) -> usize {
        self.app.window(id).map_or(0, Window::open_overlay_count)
    }
    pub fn has_open_popups(&self, id: WindowId) -> bool {
        self.app.window(id).is_some_and(Window::has_open_popups)
    }
    pub fn top_popup_root(&self, id: WindowId) -> Option<NodeId> {
        self.app.window(id).and_then(Window::top_popup_root)
    }
    pub fn portal_root(&self, id: WindowId) -> Option<NodeId> {
        self.app.window(id).map(Window::portal_root)
    }
    pub fn active_tooltip(&self, id: WindowId) -> Option<(NodeId, NodeId)> {
        self.app.window(id).and_then(Window::active_tooltip)
    }
    pub fn scroll_offset(&self, id: WindowId, node: NodeId) -> Option<LogicalPoint> {
        self.app.window(id).map(|w| w.scroll_offset(node))
    }
    pub fn scroll_viewport(&self, id: WindowId, node: NodeId) -> Option<LogicalSize> {
        self.app.window(id).map(|w| w.scroll_viewport(node))
    }
    pub fn scroll_content_size(&self, id: WindowId, node: NodeId) -> Option<LogicalSize> {
        self.app.window(id).map(|w| w.scroll_content_size(node))
    }
    pub fn render_to_image(&mut self, id: WindowId, dt_ms: f64) -> Result<RgbaImage, RenderError> {
        let _ = self.step_window(id, dt_ms)?;
        self.readback(id)
    }
    pub fn readback(&mut self, id: WindowId) -> Result<RgbaImage, RenderError> {
        self.renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Readback("unknown headless window".into()))?
            .readback()
    }
}

static HOST_ISOLATION_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
static CAPTURED_SPAWNS: parking_lot::Mutex<Vec<(String, Vec<String>)>> =
    parking_lot::Mutex::new(Vec::new());

fn record_spawn_detached(program: &str, args: &[&str]) {
    CAPTURED_SPAWNS.lock().push((
        program.to_owned(),
        args.iter().map(|s| (*s).to_owned()).collect(),
    ));
}

#[doc(hidden)]
pub struct HostIsolationGuard {
    prev_spawn: fn(&str, &[&str]),
    prev_clipboard: Option<MemoryClipboard>,
    #[cfg(target_os = "windows")]
    stealth: Option<platform_desktop_window::windows::stealth::Win32StealthGuard>,
    #[cfg(target_os = "macos")]
    stealth: Option<platform_desktop_window::macos::stealth::MacOsStealthGuard>,
    lock_guard: Option<parking_lot::MutexGuard<'static, ()>>,
}

impl HostIsolationGuard {
    pub fn enter() -> Self {
        let lock_guard = HOST_ISOLATION_LOCK.lock();
        CAPTURED_SPAWNS.lock().clear();
        let prev_spawn = crate::platform::host::replace_spawn_detached(record_spawn_detached);
        let prev_clipboard = crate::platform::native_host::replace_memory_clipboard_override(Some(
            MemoryClipboard::new(),
        ));
        #[cfg(target_os = "windows")]
        let stealth = Some(platform_desktop_window::windows::stealth::Win32StealthGuard::enter());
        #[cfg(target_os = "macos")]
        let stealth = Some(platform_desktop_window::macos::stealth::MacOsStealthGuard::enter());
        Self {
            prev_spawn,
            prev_clipboard,
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            stealth,
            lock_guard: Some(lock_guard),
        }
    }

    pub fn take_captured_spawns(&self) -> Vec<(String, Vec<String>)> {
        std::mem::take(&mut *CAPTURED_SPAWNS.lock())
    }
}

impl Drop for HostIsolationGuard {
    fn drop(&mut self) {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        drop(self.stealth.take());
        let _ = crate::platform::native_host::replace_memory_clipboard_override(
            self.prev_clipboard.take(),
        );
        let _ = crate::platform::host::replace_spawn_detached(self.prev_spawn);
        drop(self.lock_guard.take());
    }
}

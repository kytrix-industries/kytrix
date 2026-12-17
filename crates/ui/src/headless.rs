use std::{ops::Range, path::Path};

use accesskit::{ActionRequest, Role, Toggled, TreeUpdate};
use ahash::AHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

#[cfg(target_os = "windows")]
use crate::render::d3d12::renderer::D3d12Renderer as HeadlessRenderer;
#[cfg(target_os = "macos")]
use crate::render::metal::renderer::MetalRenderer as HeadlessRenderer;
#[cfg(target_os = "linux")]
use crate::render::wgpu_backend::WgpuRenderer as HeadlessRenderer;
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
    render::{capacity::BackendMode, types::RendererBackend},
    tree::{NodeId, NodeKind, WindowId},
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GpuTelemetry {
    pub command_allocators: usize,
    pub max_in_flight: usize,
    pub committed_gpu_bytes: u64,
    pub gpu_alloc_count: u64,
    pub partial_scissor_frames: u64,
    pub full_render_frames: u64,
    pub swapchain_recreate_count: u64,
    pub resize_buffers_count: u64,
    pub dirty_present_count: u64,
    pub current_max_latency: u32,
    pub last_gpu_time_us: f64,
    pub upload_arena_reallocs: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub draw_calls: usize,
    pub solid_quads: usize,
    pub effect_quads: usize,
    pub glyph_quads: usize,
    pub chart_triangles: usize,
    pub atlas_upload_bytes: u64,
    pub frame_time_us: u64,
    pub backend_name: &'static str,
    pub skipped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageDiffMetrics {
    pub max_channel_diff: u8,
    pub mean_abs_diff: f32,
    pub differing_pixels: usize,
    pub total_pixels: usize,
}

impl ImageDiffMetrics {
    pub fn differing_ratio(&self) -> f32 {
        if self.total_pixels == 0 {
            0.0
        } else {
            self.differing_pixels as f32 / self.total_pixels as f32
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RegionStats {
    pub pixel_count: usize,
    pub mean_rgba: [f32; 4],
    pub non_bg_pixels: usize,
    pub min_luma: u8,
    pub max_luma: u8,
}

impl RegionStats {
    pub fn non_bg_ratio(&self) -> f32 {
        if self.pixel_count == 0 {
            0.0
        } else {
            self.non_bg_pixels as f32 / self.pixel_count as f32
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn pixel_at(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0; 4];
        }
        let o = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[o..o + 4].try_into().unwrap_or([0; 4])
    }

    pub fn region_stats(
        &self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        bg: [u8; 4],
        tol: u8,
    ) -> RegionStats {
        let x0 = x.min(self.width);
        let y0 = y.min(self.height);
        let x1 = x.saturating_add(w).min(self.width);
        let y1 = y.saturating_add(h).min(self.height);
        if x0 >= x1 || y0 >= y1 {
            return RegionStats::default();
        }
        let (mut sum, mut count, mut non_bg) = ([0u64; 4], 0usize, 0usize);
        let (mut min_luma, mut max_luma) = (255u8, 0u8);
        for py in y0..y1 {
            for px_x in x0..x1 {
                let p = self.pixel_at(px_x, py);
                for c in 0..4 {
                    sum[c] += p[c] as u64;
                }
                let luma = ((p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8) as u8;
                min_luma = min_luma.min(luma);
                max_luma = max_luma.max(luma);
                let diff = p[0]
                    .abs_diff(bg[0])
                    .max(p[1].abs_diff(bg[1]))
                    .max(p[2].abs_diff(bg[2]))
                    .max(p[3].abs_diff(bg[3]));
                non_bg += usize::from(diff > tol);
                count += 1;
            }
        }
        let denom = count as f32;
        RegionStats {
            pixel_count: count,
            mean_rgba: [
                sum[0] as f32 / denom,
                sum[1] as f32 / denom,
                sum[2] as f32 / denom,
                sum[3] as f32 / denom,
            ],
            non_bg_pixels: non_bg,
            min_luma,
            max_luma,
        }
    }

    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<(), RenderError> {
        self.save_png_path(path.as_ref())
    }

    fn save_png_path(&self, path: &Path) -> Result<(), RenderError> {
        if let Some(p) = path.parent()
            && !p.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(p);
        }
        image::RgbaImage::from_raw(self.width, self.height, self.pixels.clone())
            .ok_or_else(|| RenderError::Readback("invalid image buffer size".into()))?
            .save(path)
            .map_err(|e| RenderError::Readback(e.to_string().into()))
    }

    pub fn diff(&self, other: &Self, tol: u8) -> Result<ImageDiffMetrics, RenderError> {
        if (self.width, self.height) != (other.width, other.height) {
            return Err(RenderError::Readback(
                "image dimensions do not match".into(),
            ));
        }
        let total = self.width as usize * self.height as usize;
        let (mut max_diff, mut sum_diff, mut diff_pixels) = (0u8, 0u64, 0usize);
        for (a, b) in self
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(other.pixels.as_chunks::<4>().0)
        {
            let d = [0, 1, 2, 3].map(|i| a[i].abs_diff(b[i]));
            let m = d[0].max(d[1]).max(d[2]).max(d[3]);
            max_diff = max_diff.max(m);
            diff_pixels += usize::from(m > tol);
            sum_diff += d.iter().map(|&v| v as u64).sum::<u64>();
        }
        Ok(ImageDiffMetrics {
            max_channel_diff: max_diff,
            mean_abs_diff: if total > 0 {
                sum_diff as f32 / (total as f32 * 4.0)
            } else {
                0.0
            },
            differing_pixels: diff_pixels,
            total_pixels: total,
        })
    }
}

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

#[doc(hidden)]
pub fn verify_core_math_color_theme() {
    use crate::{
        animation::{
            AnimationTimeline, AnimationValue, Easing, GpuMotionSlot, MotionTable, PropertyKind,
            RepeatMode, SpringConfig, TransitionCurve,
        },
        chart::{ChartContent, ChartLayer, ChartStore, PolylineLayer, TessellatedChart},
        color::{nth_root, pow_u32},
        math::{Affine2D, LogicalSize, ScaleFactor, Vec2, snap_box_edges},
        scene::ChartDrawItem,
        style::{LayoutStyle, VisualStyle},
        theme::{Theme, ThemeConfig, blend_presets, circadian_preset},
        tree::NodeId,
    };

    let _ = (
        pow_u32(2.0, 0),
        pow_u32(2.0, 3),
        nth_root(0.0, 5),
        nth_root(32.0, 5),
    );
    let p_a = circadian_preset(0x4ABFFE, 0.21, 0.17, 1.25, [200, 228, 255], 16);
    let p_b = circadian_preset(0xFE983B, 0.19, 0.16, 1.25, [255, 214, 176], 15);
    let _ = (
        blend_presets(p_a, p_b, -0.5),
        blend_presets(p_a, p_b, 0.5),
        blend_presets(p_a, p_b, 1.5),
    );
    let theme = Theme::from_config(ThemeConfig::default());
    let _ = (
        theme.circadian_backdrop(12.0 * 60.0),
        theme.circadian_backdrop(17.0 * 60.0 + 50.0),
        theme.circadian_backdrop(18.0 * 60.0 + 10.0),
        theme.circadian_backdrop(23.0 * 60.0),
    );

    let _ = snap_box_edges(f64::NAN, 0.0, 10.0, 10.0);
    let _ = LogicalSize::new(px(0.0), px(10.0)).is_empty();
    let _ = LogicalSize::new(px(10.0), px(0.0)).is_empty();
    let _ = LogicalSize::new(px(f32::NAN), px(10.0)).is_empty();
    let rot = Affine2D::rotate(0.5);
    let _ = rot.transform_rect(crate::math::LogicalRect::new(
        px(1.0),
        px(2.0),
        px(10.0),
        px(8.0),
    ));
    let _ = Affine2D::scale(2.0, 2.0).transform_rect(crate::math::LogicalRect::new(
        px(f32::MAX * 0.4),
        px(0.0),
        px(f32::MAX * 0.4),
        px(1.0),
    ));
    let _ = crate::style::InheritValue::Inherit.resolve(&true);
    let lay = LayoutStyle::default().parity_align().display_none();
    let _ = lay.is_display_none();
    let _ = VisualStyle::default().with_backdrop_blur(px(8.0));
    let _ = VisualStyle::default().with_backdrop_blur(px(f32::NAN));

    let _ = (
        SpringConfig::critical(0.0, 0.0),
        SpringConfig::critical(400.0, 2.0),
        Easing::CubicBezier(0.25, 0.1, 0.25, 1.0).eval(0.3),
        Easing::CubicBezier(0.0, 0.0, 1.0, 1.0).eval(0.5),
        Easing::CubicBezier(1.0, 0.0, 0.0, 1.0).eval(0.1),
        AnimationValue::Color(Color::WHITE).as_scalar(),
        AnimationValue::Scalar(0.5).as_color(),
        GpuMotionSlot::default(),
    );
    let mut tl = AnimationTimeline::new();
    tl.sync_clock(-1.0);
    tl.sync_clock(f64::NAN);
    tl.sync_clock(0.25);
    let n1 = NodeId::new(1, 1, 0);
    let n2 = NodeId::new(2, 1, 0);
    let _ =
        tl.start_scalar_phase_locked(None, PropertyKind::Opacity, 0.0, 1.0, 1.0, Easing::Linear);
    let h1 = tl.start_scalar_phase_locked(
        Some(n1),
        PropertyKind::Opacity,
        0.0,
        1.0,
        0.0,
        Easing::Linear,
    );
    let h2 = tl.start_scalar_phase_locked(
        Some(n1),
        PropertyKind::TranslateX,
        0.0,
        10.0,
        1.0,
        Easing::EaseOut,
    );
    tl.set_scalar(n1, PropertyKind::TranslateX, 5.0);
    tl.set_scalar(n1, PropertyKind::TranslateX, 5.0);
    tl.set_scalar(n1, PropertyKind::TranslateX, 6.0);
    tl.start_scalar(
        Some(n1),
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.2,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    tl.set_scalar(n1, PropertyKind::Opacity, 0.5);
    tl.start_scalar(
        Some(n2),
        PropertyKind::TranslateY,
        0.0,
        5.0,
        TransitionCurve::Timed {
            duration_s: f64::NAN,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.1,
    );
    for prop in [
        PropertyKind::RectX,
        PropertyKind::RectY,
        PropertyKind::RectW,
        PropertyKind::RectH,
    ] {
        tl.start_scalar(
            Some(n1),
            prop,
            0.0,
            12.0,
            TransitionCurve::Timed {
                duration_s: 0.2,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    tl.start_scalar(
        Some(n2),
        PropertyKind::RectW,
        0.0,
        24.0,
        TransitionCurve::Timed {
            duration_s: 0.0,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    tl.cancel(h1);
    tl.cancel(h1);
    tl.cancel(h2);
    let mut mt = MotionTable::default();
    let _ = mt.bind_node_full(
        n1,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::default(),
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D {
            m00: f32::NAN,
            m01: 0.0,
            m10: 0.0,
            m11: 1.0,
            tx: 0.0,
            ty: 0.0,
        },
        false,
    );
    let _ = mt.bind_node_full(
        n1,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::default(),
        true,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::translate(1.0, 1.0),
        false,
    );
    let _ = mt.bind_node_full(
        n2,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::default(),
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::IDENTITY,
        true,
    );
    let _ = mt.slot_of(n2);
    let _ = mt.generation();
    let _ = mt.refresh_from_timeline_damage(&tl);
    let _ = tl.advance(0.35);
    let _ = mt.refresh_from_timeline_damage(&tl);
    let _ = tl.advance(0.5);
    let _ = mt.refresh_from_timeline_damage(&tl);

    let mut store = ChartStore::default();
    let _ = store.get(n1);
    let _ = store.get_or_tessellate(NodeId::new(99, 1, 0), LogicalPoint::ZERO, ScaleFactor::ONE);
    let mut content = ChartContent::default();
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(0.0), px(10.0)),
            LogicalPoint::new(px(40.0), px(10.0)),
        ],
        px(1.0),
        Color::WHITE,
    )));
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(20.0), px(20.0)),
            LogicalPoint::new(px(10.0), px(20.0)),
        ],
        px(1.0),
        Color::WHITE,
    )));
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(15.0), px(0.0)),
            LogicalPoint::new(px(15.0), px(40.0)),
        ],
        px(1.0),
        Color::WHITE,
    )));
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(10.0), px(10.0)),
            LogicalPoint::new(px(10.0), px(10.0)),
        ],
        px(1.0),
        Color::WHITE,
    )));
    let mut poly = PolylineLayer::new(
        vec![
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(20.0), px(0.0)),
            LogicalPoint::new(px(20.0), px(20.0)),
        ],
        px(2.0),
        Color::WHITE,
    )
    .with_dash(-1.0, 2.0)
    .with_dash(4.0, 2.0);
    poly.closed = true;
    content.layers.push(ChartLayer::Polyline(poly));
    let mut solid_closed = PolylineLayer::new(
        vec![
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(0.0), px(0.0)),
            LogicalPoint::new(px(20.0), px(0.0)),
            LogicalPoint::new(px(20.0), px(20.0)),
        ],
        px(2.0),
        Color::WHITE,
    );
    solid_closed.closed = true;
    content.layers.push(ChartLayer::Polyline(solid_closed));
    content.layers.push(ChartLayer::Polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(0.0)),
                LogicalPoint::new(px(0.0), px(50.0)),
            ],
            px(1.5),
            Color::WHITE,
        )
        .with_dash(3.0, 2.0),
    ));
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![LogicalPoint::ZERO],
        px(1.5),
        Color::WHITE,
    )));
    content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(f32::NAN), px(0.0)),
            LogicalPoint::new(px(f32::NAN), px(1.0)),
        ],
        px(1.5),
        Color::WHITE,
    )));
    content.layers.push(ChartLayer::Polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(0.0)),
                LogicalPoint::new(px(50000.0), px(1.0)),
                LogicalPoint::new(px(50000.0), px(100000.0)),
                LogicalPoint::new(px(0.0), px(100000.0)),
            ],
            px(1.5),
            Color::WHITE,
        )
        .with_dash(1.0, 1.0),
    ));
    content.layers.push(ChartLayer::Bars(vec![
        crate::chart::BarInstance {
            x_center: f32::NAN,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
            style: crate::chart::BarStyle::Solid,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: None,
        },
        crate::chart::BarInstance {
            x_center: 10.0,
            body_width: 0.0,
            open_y: f32::NAN,
            close_y: 10.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
            style: crate::chart::BarStyle::Solid,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: None,
        },
        crate::chart::BarInstance {
            x_center: 10.0,
            body_width: 0.5,
            open_y: 2.0,
            close_y: 8.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 2.0,
            style: crate::chart::BarStyle::Ohlc,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: Some((1.0, f32::NAN)),
        },
    ]));
    content
        .layers
        .push(ChartLayer::Discs(vec![crate::chart::DiscInstance {
            center: LogicalPoint::new(px(f32::NAN), px(0.0)),
            radius: 4.0,
            color: Color::WHITE,
            glow: None,
        }]));
    for shape in [
        crate::chart::ActiveBarGlowShape::SolidCandle {
            x_center: f32::NAN,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
        },
        crate::chart::ActiveBarGlowShape::HollowCandle {
            x_center: f32::NAN,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_width: 1.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
        },
        crate::chart::ActiveBarGlowShape::OhlcBar {
            x_center: f32::NAN,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
        },
        crate::chart::ActiveBarGlowShape::OhlcBar {
            x_center: f32::MAX,
            body_width: 4.0,
            open_y: 0.0,
            close_y: 10.0,
            wick_top: 0.0,
            wick_bottom: 10.0,
            stroke_width: 1.0,
        },
        crate::chart::ActiveBarGlowShape::SegmentTip {
            tip: LogicalPoint::new(px(f32::NAN), px(0.0)),
            tip_radius: 2.0,
            stroke_width: 1.0,
            seg1_start: None,
            seg2_start: None,
        },
        crate::chart::ActiveBarGlowShape::SegmentTip {
            tip: LogicalPoint::new(px(5.0), px(5.0)),
            tip_radius: 2.0,
            stroke_width: 1.0,
            seg1_start: Some(LogicalPoint::new(px(1.0), px(1.0))),
            seg2_start: Some(LogicalPoint::new(px(9.0), px(9.0))),
        },
    ] {
        content
            .layers
            .push(ChartLayer::ActiveGlow(crate::chart::ActiveBarGlow {
                shape,
                color: Color::WHITE,
                inner_sigma: 1.0,
                outer_sigma: 2.0,
                inner_alpha: 0.5,
                outer_alpha: 0.5,
            }));
    }
    store.set(n1, content);
    assert!(store.get(n1).is_some());
    let _ = store.get_or_tessellate(n1, LogicalPoint::ZERO, ScaleFactor::ONE);
    let _ = store.get_or_tessellate(n1, LogicalPoint::ZERO, ScaleFactor::new(2.0));
    let tess = TessellatedChart::default();
    assert!(tess.is_empty());
    assert_eq!(pow_u32(2.0, 3), 8.0);
    assert!((nth_root(32.0, 5) - 2.0).abs() < 1e-4);
    assert!(crate::theme::wcag_contrast_ratio(Color::WHITE, Color::BLACK) > 15.0);
    assert_eq!(
        crate::theme::blend_over(Color::WHITE, Color::BLACK),
        Color::WHITE
    );
    let _ = ChartDrawItem {
        clip_id: 0,
        motion_id: 0,
        tess: std::sync::Arc::new(tess),
    };
}

#[doc(hidden)]
pub fn verify_reactive_tree_layout_scene() {
    use std::{rc::Rc, sync::Arc};

    use crate::{
        a11y::{A11yProjector, from_a11y_id},
        animation::MotionTable,
        chart::GpuChartGlow,
        layout::{LayoutStore, snap_centered_icon_px},
        math::Affine2D,
        scene::{BatchPlan, DisplayList},
        style::{
            Clip, FontFamilyRole, InheritValue, InheritedPatch, LayoutStyle, VisualStyle,
            resolve_dirty_subtrees,
        },
        text::shaper::TextStore,
        tree::{DomTree, NodeKind, ScrollAxes, ScrollStore},
    };

    let mut rt = ReactiveRuntime::new();
    let s_b = rt.create_signal(false);
    let s_u8 = rt.create_signal(1u8);
    let s_u32 = rt.create_signal(2u32);
    let s_us = rt.create_signal(3usize);
    let s_ous = rt.create_signal(Some(4usize));
    let s_f32 = rt.create_signal(1.0f32);
    let s_f64 = rt.create_signal(2.0f64);
    let s_smol = rt.create_signal(SmolStr::new_static("a"));
    let s_custom = rt.create_signal(vec![1i32]);
    fn call_clone<T: Clone>(v: &T) -> T {
        v.clone()
    }
    let s_b_clone = call_clone(&s_b);
    let _ = (s_b_clone.id().index(), s_b_clone.id().generation());

    let tx = rt.tx();
    tx.write(s_b, true);
    tx.write(s_u8, 2);
    tx.write(s_u32, 3);
    tx.write(s_us, 4);
    tx.write(s_ous, None);
    tx.write(s_f32, 2.5);
    tx.write(s_f64, 3.5);
    tx.write(s_smol, SmolStr::new_static("b"));
    tx.update(s_custom, |v| {
        v.push(2);
        true
    });
    let _ = rt.drain_tx();
    let _ = rt.read(s_b);
    let _ = rt.read(s_u8);
    let _ = rt.read(s_u32);
    let _ = rt.read(s_us);
    let _ = rt.read(s_ous);
    let _ = rt.read(s_f32);
    let _ = rt.read(s_f64);
    let _ = rt.read(s_smol);
    let _ = rt.update(s_custom, |_| false);

    let mut tree_win = Window::new(
        WindowId::new(0, 1),
        "rx",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let sc_root = rt.create_scope(None);
    let sc_child = rt.create_scope(Some(sc_root));
    let sig_a = rt.create_signal_scoped(1i32, Some(sc_child));
    let sig_b = rt.create_signal_scoped(2i32, Some(sc_child));
    let sig_c = rt.create_signal_scoped(3i32, Some(sc_child));
    let sig_d = rt.create_signal_scoped(0i32, Some(sc_root));
    let eff = rt.create_effect(&mut tree_win, Some(sc_child), move |r, w| {
        let phase = r.read(sig_d).copied().unwrap_or(0);
        if phase == 0 {
            let _ = r.read(sig_a).copied();
            let _ = r.read(sig_c).copied();
        } else if phase == 1 {
            let inner = r.create_effect(w, None, move |r2, _| {
                let _ = r2.read(sig_a).copied();
            });
            let _ = r.read(sig_a).copied();
            let _ = r.read(sig_b).copied();
            let _ = r.read(sig_c).copied();
            r.dispose_effect(inner);
        } else if phase == 2 {
            let _ = r.read(sig_b).copied();
            let _ = r.read(sig_c).copied();
        }
    });
    let _ = rt.flush(&mut tree_win);
    rt.write(sig_d, 1);
    let _ = rt.flush(&mut tree_win);
    rt.write(sig_d, 2);
    let _ = rt.flush(&mut tree_win);
    rt.write(sig_d, 3);
    rt.write(sig_d, 3);
    let _ = rt.flush(&mut tree_win);
    let mut inner_win = Window::new(
        WindowId::new(0, 2),
        "rx2",
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    rt.batch_flush(&mut tree_win, |r| {
        r.batch(|_| {});
        r.batch_flush(&mut inner_win, |_| {});
    });

    let sig_zero = rt.create_signal(0i32);
    let eff_zero = rt.create_effect(&mut tree_win, None, move |r, _| {
        if r.read_untracked(sig_zero).copied() == Some(0) {
            let _ = r.read(sig_zero);
        }
    });
    rt.write(sig_zero, 1);
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_zero);

    let sc_re = rt.create_scope(None);
    let sig_re1 = rt.create_signal(0i32);
    let sig_re2 = rt.create_signal_scoped(1i32, Some(sc_re));
    let sig_dead = rt.create_signal_scoped(1i32, Some(sc_re));
    let eff_re = rt.create_effect(&mut tree_win, None, move |r, _| {
        let step = r.read(sig_re1).copied().unwrap_or(0);
        if step == 0 {
            let _ = r.read(sig_re2);
        } else {
            r.dispose_scope(sc_re);
            let _ = r.read(sig_dead);
        }
    });
    rt.write(sig_re1, 1);
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_re);

    let sc_sigs = rt.create_scope(None);
    let sig_mid = rt.create_signal_scoped(2i32, Some(sc_sigs));
    let sig_head = rt.create_signal_scoped(1i32, Some(sc_sigs));
    let sig_tail = rt.create_signal_scoped(3i32, Some(sc_sigs));
    let eff_unlink = rt.create_effect(&mut tree_win, None, move |r, _| {
        let _ = r.read(sig_head).copied();
        let _ = r.read(sig_mid).copied();
        let _ = r.read(sig_tail).copied();
    });
    let sc_tail_only = rt.create_scope(None);
    let sig_t1 = rt.create_signal_scoped(1i32, None);
    let sig_t2 = rt.create_signal_scoped(2i32, Some(sc_tail_only));
    let eff_tail = rt.create_effect(&mut tree_win, None, move |r, _| {
        let _ = r.read(sig_t1).copied();
        let _ = r.read(sig_t2).copied();
    });
    let _ = rt.flush(&mut tree_win);
    let mut slab = crate::reactive::GenSlab::<i32>::default();
    let (si, sg) = slab.insert(7);
    let _ = slab.remove(si, sg);
    let _ = slab.get_by_index(si);
    let _ = slab.get_mut_by_index(si);
    let _ = slab.get_mut_by_index(999);
    let mut win_batch = Window::new(
        WindowId::new(0, 3),
        "rx3",
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    rt.batch(|r| {
        let _ = r.flush(&mut win_batch);
    });

    let sig_head_new = rt.create_signal(10i32);
    let sig_tail_old = rt.create_signal(20i32);
    let sig_flip = rt.create_signal(false);
    let eff_prepend = rt.create_effect(&mut tree_win, None, move |r, _| {
        if r.read_untracked(sig_flip).copied().unwrap_or(false) {
            let _ = r.read(sig_head_new);
        }
        let _ = r.read(sig_tail_old);
    });
    let _ = rt.flush(&mut tree_win);
    rt.write(sig_flip, true);
    rt.write(sig_tail_old, 21);
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_prepend);

    let sig_reent = rt.create_signal(0i32);
    let eff_reent = rt.create_effect(&mut tree_win, None, move |r, w| {
        if r.read(sig_reent).copied().unwrap_or(0) == 1 {
            r.write(sig_reent, 2);
            let _ = r.flush(w);
        }
    });
    rt.write(sig_reent, 1);
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_reent);

    let sig_self = rt.create_signal(0i32);
    let sig_self2 = rt.create_signal(1i32);
    let slot_self: std::rc::Rc<std::cell::Cell<Option<crate::reactive::EffectId>>> =
        std::rc::Rc::new(std::cell::Cell::new(None));
    let slot_c = std::rc::Rc::clone(&slot_self);
    let eff_self = rt.create_effect(&mut tree_win, None, move |r, _| {
        let _ = r.read(sig_self);
        if let Some(id) = slot_c.get() {
            r.dispose_effect(id);
            let _ = r.read(sig_self2);
        }
    });
    slot_self.set(Some(eff_self));
    rt.write(sig_self, 1);
    let _ = rt.flush(&mut tree_win);

    let sig_nest = rt.create_signal(0i32);
    let sig_shared = rt.create_signal(42i32);
    let sig_shared2 = rt.create_signal(43i32);
    let sig_shared3 = rt.create_signal(44i32);
    let sig_mid_flip = rt.create_signal(false);
    let eff_outer = rt.create_effect(&mut tree_win, None, move |r, w| {
        let _ = r.read(sig_nest);
        let e_mid = r.create_effect(w, None, move |r2, w2| {
            let step = r2.read_untracked(sig_mid_flip).copied().unwrap_or(false);
            if step {
                let _ = r2.read(sig_shared3);
            }
            let _ = r2.read(sig_shared);
            let _ = r2.read(sig_shared2);
            let e_deep = r2.create_effect(w2, None, move |r3, _| {
                let _ = r3.read(sig_shared);
            });
            let _ = r2.flush(w2);
            if step {
                let _ = r2.read(sig_shared);
            }
            r2.dispose_effect(e_deep);
        });
        let _ = r.flush(w);
        r.write(sig_mid_flip, true);
        r.write(sig_shared2, 45);
        let _ = r.flush(w);
        r.dispose_effect(e_mid);
    });
    let _ = rt.flush(&mut tree_win);
    rt.dispose_effect(eff_outer);

    rt.dispose_scope(sc_sigs);
    rt.dispose_scope(sc_tail_only);
    rt.dispose_effect(eff_unlink);
    rt.dispose_effect(eff_tail);
    rt.dispose_effect(eff);
    rt.dispose_scope(sc_child);
    rt.dispose_scope(sc_child);
    rt.dispose_scope(sc_root);
    let _ = rt.scope_parent(sc_child);
    let _ = rt.read(sig_dead);
    let _ = rt.read_untracked(sig_dead);
    let _ = rt.write(sig_dead, 2);

    let mut dom = DomTree::new(WindowId::new(0, 1));
    let root = dom.root();
    let _ = root.generation();
    let def_l = LayoutStyle::default_rc();
    let def_v = Arc::new(VisualStyle::default());
    let p1 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p1");
    let p2 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p2");
    let c1 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c1");
    let c2 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c2");
    let c3 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c3");
    let _ = dom.reorder_child(p1, c3, 0);
    let _ = dom.reorder_child(p1, c1, 2);
    let _ = dom.reorder_child(p1, c1, 99);
    let _ = dom.reorder_child(p2, c1, 0);
    let foreign = crate::tree::NodeId::new(0, 1, 99);
    let _ = dom.next_sibling(root);
    let _ = dom.next_sibling(foreign);
    let _ = dom.next_sibling(c3);
    let _ = dom.next_sibling(c1);
    let _ = dom.validate(foreign);
    let _ = dom.node_id_from_index(999);
    let leaf_img = dom
        .create_node(
            p2,
            NodeKind::Image(crate::tree::ImageNodeId(1)),
            Rc::clone(&def_l),
            Arc::clone(&def_v),
        )
        .expect("leaf_img");
    let _ = dom.create_node(
        leaf_img,
        NodeKind::Box,
        Rc::clone(&def_l),
        Arc::clone(&def_v),
    );
    let _ = dom.create_node(
        foreign,
        NodeKind::Box,
        Rc::clone(&def_l),
        Arc::clone(&def_v),
    );
    let _ = dom.reparent(root, p1);
    let _ = dom.reparent(c1, foreign);
    let _ = dom.reparent(p1, leaf_img);
    let _ = dom.reparent(c1, p1);
    let _ = dom.remove_subtree(root);
    let _ = dom.remove_subtree(foreign);
    dom.set_geometry(foreign, Default::default());
    dom.set_layout_inset_silent(foreign, LogicalPoint::ZERO);
    dom.commit_inherited_style(foreign, crate::style::InheritedStyle::root_default());
    dom.set_hidden_text_stale(foreign, false);
    let _ = dom.set_inherited_patch(foreign, InheritedPatch::default());
    let _ = dom.set_layout_style(foreign, Rc::clone(&def_l));
    let _ = dom.set_visual_style(foreign, Arc::clone(&def_v));

    let hid_txt = dom
        .create_node(
            p1,
            NodeKind::Text(crate::tree::TextNodeId(1)),
            Rc::clone(&def_l),
            Arc::clone(&def_v),
        )
        .expect("hid_txt");
    dom.set_hidden_text_stale(c1, true);
    dom.set_hidden_text_stale(c1, false);
    let _ = dom.set_inherited_patch(
        p1,
        InheritedPatch {
            visible: InheritValue::Value(false),
            enabled: InheritValue::Value(false),
            cursor: InheritValue::Value(crate::style::Cursor::Pointer),
            pointer_events: InheritValue::Value(false),
            font_family_role: InheritValue::Value(FontFamilyRole::Mono),
            font_size: InheritValue::Value(px(20.0)),
            ..Default::default()
        },
    );
    resolve_dirty_subtrees(&mut dom);
    let _ = dom.set_inherited_patch(
        p1,
        InheritedPatch {
            visible: InheritValue::Value(false),
            foreground: InheritValue::Value(Color::WHITE),
            font_family_role: InheritValue::Value(FontFamilyRole::Mono),
            font_size: InheritValue::Value(px(20.0)),
            ..Default::default()
        },
    );
    resolve_dirty_subtrees(&mut dom);
    let _ = dom.set_inherited_patch(
        p1,
        InheritedPatch {
            visible: InheritValue::Value(true),
            font_family_role: InheritValue::Value(FontFamilyRole::Mono),
            font_size: InheritValue::Value(px(20.0)),
            ..Default::default()
        },
    );
    resolve_dirty_subtrees(&mut dom);
    let _ = dom.set_inherited_patch(p1, InheritedPatch::default());
    resolve_dirty_subtrees(&mut dom);
    let _ = dom.remove_subtree(hid_txt);
    let _ = dom.validate(root);

    let mut scroll = ScrollStore::new();
    scroll.set_scroll(p1, ScrollAxes::Both);
    scroll.set_scroll(p1, ScrollAxes::Both);
    scroll.set_scroll(p2, ScrollAxes::Both);
    scroll.mark_mutated(p1);
    scroll.mark_mutated(p2);
    scroll.remove_node(p2);
    let st = scroll.get_mut(p1).expect("p1 scroll");
    st.offset = LogicalPoint::new(px(f32::NAN), px(f32::NAN));
    let _ = st.clamp();
    st.offset = LogicalPoint::new(px(5.0), px(5.0));
    let vl_empty = crate::tree::VirtualListState::uniform(0, px(10.0), 0);
    let _ = vl_empty.index_at(px(0.0));
    let vl_big = crate::tree::VirtualListState::uniform(10, px(10.0), 0);
    let _ = vl_big.compute_visible_range(px(f32::MAX), px(f32::MAX));
    let mut hb = crate::tree::HitboxList::default();
    hb.push(crate::tree::Hitbox {
        node: p1,
        local_rect: crate::math::LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
        base_local_rect: crate::math::LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
        has_rect_override: false,
        world_aabb: crate::math::LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
        world_transform: Affine2D {
            m00: 0.0,
            m01: 0.0,
            m10: 0.0,
            m11: 0.0,
            tx: 0.0,
            ty: 0.0,
        },
        corner_radii: Default::default(),
        clip_id: crate::tree::HitboxList::NO_CLIP,
        motion_id: 0,
        cursor: crate::style::Cursor::Default,
        pointer_events: true,
        enabled: true,
    });
    let _ = hb.hit_test(LogicalPoint::new(px(5.0), px(5.0)));

    let texts = TextStore::default();
    let mut focus = crate::interaction::FocusManager::default();
    let mut proj = A11yProjector::default();
    proj.activate();
    let _ = from_a11y_id(&dom, accesskit::NodeId(0));
    let _ = proj.build_update(&mut dom, &texts, &scroll, &focus);
    let c4 = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c4");
    let p3 = dom
        .create_node(root, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("p3");
    let c5_scroll = dom
        .create_node(p1, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("c5_scroll");
    dom.set_geometry(
        c5_scroll,
        crate::tree::LayoutGeometry {
            world_rect: crate::math::LogicalRect::new(px(2.0), px(2.0), px(10.0), px(10.0)),
            ..Default::default()
        },
    );
    let _ = dom.reparent(c1, p3);
    let _ = dom.set_layout_style(c2, Rc::new(LayoutStyle::default().display_none()));
    let _ = dom.reparent(c3, p2);
    let _ = proj.build_update(&mut dom, &texts, &scroll, &focus);
    dom.mark_dirty(c4, crate::tree::DirtyFlags::A11Y);
    let _ = proj.build_update(&mut dom, &texts, &scroll, &focus);
    let _ = dom.remove_subtree(c5_scroll);
    let _ = dom.remove_subtree(c4);
    let _ = dom.remove_subtree(c2);
    let _ = focus.focus(&dom, c1, false);
    let _ = proj.build_update(&mut dom, &texts, &scroll, &focus);

    let _ = (
        snap_centered_icon_px(10, 8.9),
        snap_centered_icon_px(10, 1.0),
        crate::layout::scale_taffy_style(&Default::default(), 1.0),
    );
    let mut ls = LayoutStore::new();
    let bound_outer = dom
        .create_node(
            root,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(400.0), px(400.0))
                    .column()
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("outer");
    let bound_inner = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(120.0), px(120.0))
                    .flex_shrink(0.0)
                    .clip(Clip::Bounds)
                    .column()
                    .hide_overflow_children(),
            ),
            Arc::clone(&def_v),
        )
        .expect("inner");
    let row_ov = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(80.0), px(30.0))
                    .flex_shrink(0.0)
                    .row()
                    .hide_overflow_children(),
            ),
            Arc::clone(&def_v),
        )
        .expect("row_ov");
    let _ = dom.create_node(
        row_ov,
        NodeKind::Box,
        Rc::new(
            LayoutStyle::default()
                .size(px(10.0), px(10.0))
                .display_none(),
        ),
        Arc::clone(&def_v),
    );
    let _ = dom.create_node(
        row_ov,
        NodeKind::Box,
        Rc::new(LayoutStyle::default().size(px(10.0), px(10.0)).absolute()),
        Arc::clone(&def_v),
    );
    let _ = dom.create_node(
        row_ov,
        NodeKind::Box,
        Rc::new(
            LayoutStyle::default()
                .size(px(50.0), px(20.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let row_ov_tail = dom
        .create_node(
            row_ov,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(60.0), px(20.0))
                    .flex_shrink(0.0),
            ),
            Arc::clone(&def_v),
        )
        .expect("row_ov_tail");
    let _ = dom.create_node(
        row_ov,
        NodeKind::Box,
        Rc::new(
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let col_child = dom
        .create_node(
            bound_inner,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(50.0), px(200.0))
                    .flex_shrink(0.0),
            ),
            Arc::clone(&def_v),
        )
        .expect("col_child");
    let mut pad_pct_l = LayoutStyle::default()
        .size(px(32.0), px(24.0))
        .flex_shrink(0.0)
        .row()
        .align_center()
        .justify_center();
    pad_pct_l.taffy.padding = taffy::Rect::percent(0.1);
    let rect_parent = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(pad_pct_l),
            Arc::clone(&def_v),
        )
        .expect("rect_parent");
    let _ = dom.create_node(
        rect_parent,
        NodeKind::Image(crate::tree::ImageNodeId(2)),
        Rc::new(
            LayoutStyle::default()
                .size(px(12.0), px(8.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let row_ns = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(60.0), px(24.0))
                    .flex_shrink(0.0)
                    .row()
                    .align_center(),
            ),
            Arc::clone(&def_v),
        )
        .expect("row_ns");
    let _ = dom.create_node(
        row_ns,
        NodeKind::Image(crate::tree::ImageNodeId(3)),
        Rc::new(
            LayoutStyle::default()
                .size(px(12.0), px(8.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let img_fit_parent = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(20.0), px(20.0))
                    .flex_shrink(0.0),
            ),
            Arc::clone(&def_v),
        )
        .expect("img_fit");
    let _ = dom.create_node(
        img_fit_parent,
        NodeKind::Image(crate::tree::ImageNodeId(4)),
        Rc::new(
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .flex_shrink(0.0),
        ),
        Arc::clone(&def_v),
    );
    let _ = dom.create_node(
        bound_outer,
        NodeKind::Box,
        Rc::new(
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .flex_shrink(0.0),
        ),
        Arc::new(VisualStyle::default().with_radius(px(10.0))),
    );
    let mut fit_px_l = LayoutStyle::default().clip(Clip::Bounds);
    fit_px_l.taffy.size.width = taffy::Dimension::fit_content_px(50.0);
    let _ = dom.create_node(
        bound_outer,
        NodeKind::Box,
        Rc::new(fit_px_l),
        Arc::clone(&def_v),
    );
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let mut pct_l = LayoutStyle::default().clip(Clip::Bounds);
    pct_l.taffy.size.width = taffy::Dimension::percent(0.5);
    pct_l.taffy.size.height = taffy::Dimension::fit_content();
    let pct_n = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(pct_l),
            Arc::clone(&def_v),
        )
        .expect("pct");
    let pct_child = dom
        .create_node(pct_n, NodeKind::Box, Rc::clone(&def_l), Arc::clone(&def_v))
        .expect("pct_child");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    dom.mark_dirty(col_child, crate::tree::DirtyFlags::LAYOUT);
    dom.mark_dirty(pct_child, crate::tree::DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let _ = dom.set_layout_style(
        col_child,
        Rc::new(LayoutStyle::default().size(px(50.0), px(20.0))),
    );
    let _ = dom.set_layout_style(
        pct_child,
        Rc::new(LayoutStyle::default().size(px(30.0), px(60.0))),
    );
    let _ = dom.set_layout_style(
        bound_inner,
        Rc::new(
            LayoutStyle::default()
                .size(px(150.0), px(150.0))
                .clip(Clip::Bounds),
        ),
    );
    let _ = dom.set_layout_style(
        row_ov_tail,
        Rc::new(
            LayoutStyle::default()
                .size(px(10.0), px(20.0))
                .flex_shrink(0.0),
        ),
    );
    let fresh_sub = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(20.0), px(20.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("fresh_sub");
    dom.mark_dirty(fresh_sub, crate::tree::DirtyFlags::LAYOUT);
    dom.mark_dirty(col_child, crate::tree::DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let hoister = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(40.0), px(40.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("hoister");
    let hoisted_child = dom
        .create_node(
            hoister,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(10.0), px(10.0)).absolute()),
            Arc::clone(&def_v),
        )
        .expect("hoisted_child");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let none_parent = dom
        .create_node(
            bound_outer,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(20.0), px(20.0))
                    .display_none(),
            ),
            Arc::clone(&def_v),
        )
        .expect("none_parent");
    let none_child = dom
        .create_node(
            none_parent,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(10.0), px(10.0))),
            Arc::clone(&def_v),
        )
        .expect("none_child");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    dom.mark_dirty(none_child, crate::tree::DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    dom.mark_dirty(hoisted_child, crate::tree::DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let mix_mid = dom
        .create_node(
            dom.root(),
            NodeKind::Box,
            Rc::new(LayoutStyle::default().row()),
            Arc::clone(&def_v),
        )
        .expect("mix_mid");
    let mix_bound = dom
        .create_node(
            mix_mid,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(80.0), px(40.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("mix_bound");
    let mix_slot = dom
        .create_node(
            mix_bound,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().display_none()),
            Arc::clone(&def_v),
        )
        .expect("mix_slot");
    let mix_root_sib = dom
        .create_node(
            dom.root(),
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            Arc::clone(&def_v),
        )
        .expect("mix_root_sib");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let _ = dom.set_layout_style(
        mix_slot,
        Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
    );
    dom.mark_dirty(mix_root_sib, crate::tree::DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let _ = dom
        .geometry(mix_slot)
        .filter(|g| g.local_rect.size.width.0 > 1.0)
        .expect("mix_slot geom");
    let outer_bound = dom
        .create_node(
            dom.root(),
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(120.0), px(80.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("outer_bound");
    let nest_mid = dom
        .create_node(
            outer_bound,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().row()),
            Arc::clone(&def_v),
        )
        .expect("nest_mid");
    let inner_bound = dom
        .create_node(
            nest_mid,
            NodeKind::Box,
            Rc::new(
                LayoutStyle::default()
                    .size(px(60.0), px(30.0))
                    .clip(Clip::Bounds),
            ),
            Arc::clone(&def_v),
        )
        .expect("inner_bound");
    let nest_slot = dom
        .create_node(
            inner_bound,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().display_none()),
            Arc::clone(&def_v),
        )
        .expect("nest_slot");
    let outer_sib = dom
        .create_node(
            outer_bound,
            NodeKind::Box,
            Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            Arc::clone(&def_v),
        )
        .expect("outer_sib");
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let _ = dom.set_layout_style(
        nest_slot,
        Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
    );
    dom.mark_dirty(outer_sib, crate::tree::DirtyFlags::LAYOUT);
    let _ = ls.compute(
        &mut dom,
        &mut scroll,
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::new(1.5),
        |_, _, _, _, _| LogicalSize::ZERO,
    );
    let _ = dom
        .geometry(nest_slot)
        .filter(|g| g.local_rect.size.width.0 > 1.0)
        .expect("nest_slot geom");
    ls.shift_descendant_parent_origins(crate::tree::NodeId::new(999, 1, 0), 1.0, 1.0);

    let mut dl = DisplayList::new();
    dl.reset([128, 128], Color::BLACK);
    dl.emit_chart(crate::scene::ChartDrawItem {
        clip_id: 0,
        motion_id: 0,
        tess: Arc::new(crate::chart::TessellatedChart::default()),
    });
    dl.push_clip([0.0, 0.0, 100.0, 100.0], [0.0; 4], 0);
    dl.pop_clip();
    dl.pop_clip();
    dl.items.push(crate::scene::RenderBatch::TexQuads {
        start: 0,
        count: 0,
        source: crate::scene::TexSource::Atlas(0),
    });
    dl.emit_quad(crate::scene::EffectQuad::solid(
        [0.0, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        1,
    ));
    dl.emit_quad(crate::scene::EffectQuad::solid(
        [2000.0, 2000.0, 20.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    for (r, mid) in [
        ([0.0, 0.0, 10.0, 10.0], 0u32),
        ([0.0, 0.0, 0.0, 10.0], 0u32),
        ([f32::NAN, 0.0, 10.0, 10.0], 0u32),
        ([0.0, 0.0, 10.0, 10.0], 1u32),
    ] {
        dl.emit_tex_quad(
            crate::scene::TexQuad {
                rect: r,
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0; 4],
                radii: [0.0; 4],
                meta: [0, mid, crate::scene::TexQuad::MODE_MASK, 0],
            },
            crate::scene::TexSource::Atlas(0),
        );
    }
    dl.emit_quad(crate::scene::EffectQuad::solid(
        [0.0, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        1,
    ));
    let glow = GpuChartGlow {
        bounds: [10.0, 10.0, 20.0, 20.0],
        color: [1.0; 4],
        geom_a: [10.0, 10.0, 30.0, 30.0],
        geom_b: [4.0, 2.0, 0.0, 0.0],
        geom_c: [0.0; 4],
        falloff: [1.0, 0.0, 0.0, 0.0],
        kind: 0,
        clip_id: 0,
        motion_id: 1,
        max_r: 4.0,
    };
    dl.emit_chart_glow(glow);
    dl.emit_chart_glow(glow);
    let mut mt = MotionTable::default();
    let mut tl = crate::animation::AnimationTimeline::new();
    let _ = mt.bind_node_full(
        n_dummy(),
        0,
        crate::math::Vec2::ZERO,
        1.0,
        crate::animation::NodeMotionSnapshot::default(),
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::rotate(0.5),
        false,
    );
    let mut plan = BatchPlan::default();
    plan.rebuild(&dl, None);
    plan.rebuild(&dl, Some(&mt));
    tl.set_scalar(n_dummy(), crate::animation::PropertyKind::TranslateX, 5.0);
    tl.set_scalar(n_dummy(), crate::animation::PropertyKind::Rotate, 0.5);
    mt.refresh_from_timeline(&tl);
    plan.rebuild(&dl, Some(&mt));
    let mut dl_edge = DisplayList::new();
    dl_edge.reset([128, 128], Color::BLACK);
    dl_edge.emit_tex_quad(
        crate::scene::TexQuad {
            rect: [0.0, 0.0, 10.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, crate::scene::TexQuad::MODE_MASK, 0],
        },
        crate::scene::TexSource::Atlas(0),
    );
    dl_edge.emit_tex_quad(
        crate::scene::TexQuad {
            rect: [0.0, 0.0, 0.0, 10.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, crate::scene::TexQuad::MODE_MASK, 0],
        },
        crate::scene::TexSource::Atlas(1),
    );
    dl_edge.emit_quad(crate::scene::EffectQuad::solid(
        [f32::NAN, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    dl_edge.emit_quad(crate::scene::EffectQuad::solid(
        [0.0, 0.0, 0.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    let mut plan_edge = BatchPlan::default();
    plan_edge.rebuild(&dl_edge, None);
    assert!(dom.is_alive(dom.root()));
    assert_eq!(dl_edge.quads.len(), 2);
    assert!(!plan_edge.batches.is_empty());
    assert_eq!(mt.get(0), crate::animation::GpuMotionSlot::IDENTITY);
}

fn n_dummy() -> NodeId {
    NodeId::new(10, 1, 0)
}

#[doc(hidden)]
pub fn verify_text_resources_tooltip_kit() {
    use std::sync::Arc;

    use bytes::Bytes;

    use crate::{
        kit::{
            context::UiContext,
            icon::{Icon, IconName, IconRasterCache},
        },
        resources::{DecodedImage, ParsedSvg, ResourceId, ResourceManager, decode_image_bytes},
        style::{FontFamilyRole, LayoutStyle, VisualStyle},
        text::{
            atlas::{AtlasKind, GlyphAtlas, GlyphKey},
            edit::{TextBuffer, TextEditor},
            shaper::{TextContent, TextShaper, TextSpan, TextStyle, TextWrap},
        },
        theme::{Theme, ThemeConfig},
        tooltip::{TooltipContent, apply_visible_tooltip_content},
    };

    let _ = crate::text::shaper::as_glyph_run(parley::PositionedLayoutItem::InlineBox(
        parley::PositionedInlineBox {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 0.0,
            baseline: None,
            id: 0,
            kind: parley::InlineBoxKind::InFlow,
        },
    ));
    let _ = crate::text::shaper::resolve_cap_height(0.0, 1.0, 14.0);
    let empty_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(Vec::new())),
        index: 0,
    };
    let _ = crate::text::shaper::FastFont::from_data(empty_fd.clone(), 14.0, 1.3, 0.0);
    let _ =
        crate::text::shaper::FastShaperTable::build(empty_fd.clone(), 0.0, None, 14.0, 1.3, false);

    let mut min_ttf = Vec::new();
    let push_u16 = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_be_bytes());
    let push_u32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_be_bytes());
    let mut cmap = Vec::new();
    push_u16(&mut cmap, 0);
    push_u16(&mut cmap, 1);
    push_u16(&mut cmap, 3);
    push_u16(&mut cmap, 1);
    push_u32(&mut cmap, 12);
    push_u16(&mut cmap, 4);
    push_u16(&mut cmap, 38);
    push_u16(&mut cmap, 0);
    push_u16(&mut cmap, 6);
    push_u16(&mut cmap, 4);
    push_u16(&mut cmap, 1);
    push_u16(&mut cmap, 2);
    for v in [0x0020u16, 0x0041, 0xFFFF, 0, 0x0020, 0x0041, 0xFFFF] {
        push_u16(&mut cmap, v);
    }
    for v in [(-0x20i16 + 1) as u16, (-0x41i16 + 1) as u16, 1u16, 0, 0, 0] {
        push_u16(&mut cmap, v);
    }
    let mut head = vec![0u8; 56];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut hhea = vec![0u8; 36];
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&2u16.to_be_bytes());
    let mut hmtx = Vec::new();
    for _ in 0..2 {
        push_u16(&mut hmtx, 500);
        push_u16(&mut hmtx, 0);
    }
    let mut maxp = Vec::new();
    push_u32(&mut maxp, 0x0000_5000);
    push_u16(&mut maxp, 2);
    maxp.extend_from_slice(&[0, 0]);
    let tables: [(&[u8; 4], &[u8]); 5] = [
        (b"cmap", &cmap),
        (b"head", &head),
        (b"hhea", &hhea),
        (b"hmtx", &hmtx),
        (b"maxp", &maxp),
    ];
    push_u32(&mut min_ttf, 0x0001_0000);
    push_u16(&mut min_ttf, 5);
    push_u16(&mut min_ttf, 64);
    push_u16(&mut min_ttf, 2);
    push_u16(&mut min_ttf, 16);
    let mut off = 12u32 + 5 * 16;
    for (tag, data) in tables {
        min_ttf.extend_from_slice(tag);
        push_u32(&mut min_ttf, 0);
        push_u32(&mut min_ttf, off);
        push_u32(&mut min_ttf, data.len() as u32);
        off += data.len() as u32;
    }
    for (_, data) in tables {
        min_ttf.extend_from_slice(data);
    }
    let min_fd = parley::FontData {
        data: parley::fontique::Blob::new(Arc::new(min_ttf)),
        index: 0,
    };
    let mut tbl =
        crate::text::shaper::FastShaperTable::build(min_fd.clone(), 0.0, None, 14.0, 1.2, false)
            .expect("min tbl");
    let _ = tbl.shape_line(
        "A~\u{4E00}\u{4E00}\t",
        &[],
        Color::WHITE,
        0.0,
        None,
        None,
        0.0,
    );
    let _ = tbl.shape_line("\u{4E00}", &[], Color::WHITE, 0.0, None, None, 0.0);

    let mut atlas = GlyphAtlas::new(512, 2);
    let mut shaper = TextShaper::new();
    let ts = TextStyle::default()
        .with_family_role(FontFamilyRole::Mono)
        .with_tabular_nums(true)
        .with_wrap(TextWrap::Word);
    let _ = shaper.shape("", &[], &ts, None);
    let sh = shaper.shape("hello world\nline2", &[], &ts, Some(200.0));
    let _ = sh.selection_rects(0, 5);
    let _ = sh.selection_rects(5, 5);
    let _ = atlas.get_or_rasterize(&empty_fd, GlyphKey::new((0, 0), 0, 14.0, 0, 0.0), 0);
    let run = sh.lines.first().and_then(|l| l.runs.first()).expect("run");
    let mut sys_tbl = crate::text::shaper::FastShaperTable::build(
        run.font_data.clone(),
        0.0,
        None,
        14.0,
        1.2,
        false,
    )
    .expect("sys_tbl");
    let _ = sys_tbl.shape_line(
        "é\u{E000}é\u{4E00}\u{4E00}",
        &[],
        Color::WHITE,
        0.0,
        None,
        None,
        0.0,
    );
    let _ = sys_tbl.shape_line("\u{4E00}\u{4E00}", &[], Color::WHITE, 0.0, None, None, 0.0);
    let mut fb_tbl = crate::text::shaper::FastShaperTable::build(
        min_fd,
        0.0,
        Some((run.font_data.clone(), 0.0)),
        14.0,
        1.2,
        false,
    )
    .expect("fb_tbl");
    let _ = fb_tbl.shape_line("é\u{4E00}", &[], Color::WHITE, 0.0, None, None, 0.0);
    let _ = fb_tbl.shape_line("\u{4E00}", &[], Color::WHITE, 0.0, None, None, 0.0);
    let gid = run.glyphs.first().map_or(1, |g| g.glyph_id);
    let _ = atlas.get_or_rasterize(
        &run.font_data,
        GlyphKey::new(run.font_key, u16::MAX, 14.0, 0, 10.0),
        0,
    );
    let _ = atlas.get_or_rasterize(
        &run.font_data,
        GlyphKey::new(run.font_key, gid, 32.0, 0, 0.0),
        0,
    );
    let mut tiny_atlas = GlyphAtlas::new(16, 1);
    let sh_w = shaper.shape("W", &[], &ts, None);
    let rk_w = sh_w
        .lines
        .first()
        .and_then(|l| l.runs.first())
        .expect("run w");
    let gid_w = rk_w.glyphs.first().expect("gid w").glyph_id;
    let _ = tiny_atlas.get_or_rasterize(
        &rk_w.font_data,
        GlyphKey::new(rk_w.font_key, gid_w, 600.0, 0, 0.0),
        0,
    );
    let _ = shaper.shape(
        "nan",
        &[],
        &TextStyle::default().with_size(px(f32::NAN)),
        None,
    );
    let _ = shaper.shape("中乍中\u{10FFFD}", &[], &ts, None);
    let mut big_extra = String::with_capacity(4100 * 3);
    for cp in 0x4E00u32..(0x4E00 + 4100) {
        big_extra.push(char::from_u32(cp).expect("cjk"));
    }
    let _ = shaper.shape(&big_extra, &[], &ts, None);
    let _ = shaper.shape("\u{4E00}\u{4F00}\u{4E00}", &[], &ts, None);
    for i in 0..4100u32 {
        let s = format!("k{i}");
        let _ = shaper.shape(&s, &[], &ts, None);
    }
    let mut miss_ts = TextStyle::default().with_size(px(17.5));
    miss_ts.font_family = "KytrixNoneTable".into();
    shaper.insert_fast_table(&miss_ts, None);
    let _ = shaper.shape("none_tbl", &[], &miss_ts, None);
    for fam in ["serif", "monospace", "__KytrixMissingFont__"] {
        let fs_s = TextStyle {
            font_family: fam.into(),
            ..Default::default()
        };
        let _ = shaper.shape("a中\tb", &[], &fs_s, Some(100.0));
    }
    for i in 0..130u16 {
        let s = TextStyle::default().with_size(px(10.0 + i as f32 * 0.25));
        let _ = shaper.shape("ab中中", &[], &s, None);
    }

    let small_px = vec![255u8; 4 * 4 * 4];
    for _ in 0..520 {
        let _ = atlas.alloc_upload(AtlasKind::Mask, 2, 2, 0, 0, &small_px);
    }
    let _ = atlas.dirty_since(0);
    let px_blk = vec![255u8; 128 * 128 * 4];
    for i in 0..40u16 {
        let kind = if i < 20 {
            AtlasKind::Mask
        } else {
            AtlasKind::Color
        };
        let _ = atlas.alloc_upload(kind, 128, 128, 0, 0, &px_blk);
    }
    let _ = atlas.alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[1, 2]);
    let _ = (atlas.total_upload_bytes(), atlas.dirty_since(1));

    let b1 = TextBuffer::from_text("hello world");
    let b2 = TextBuffer::from_text("hello world");
    let _ = b1 == b2;
    let mut ed = TextEditor::default();
    let mut clauses = smallvec::SmallVec::new();
    clauses.push(crate::event::ImeClause {
        range: 0..2,
        kind: crate::event::ImeClauseKind::Target,
    });
    let pre = crate::event::ImePreedit {
        text: "pq".into(),
        cursor: Some(1..1),
        clauses,
        replace_range: None,
    };
    ed.handle_ime(crate::event::ImeEvent::Preedit(Box::new(pre.clone())), 1);
    let _ = ed.clear(1);
    ed.set_text("alpha beta gamma");
    let sh_ed = shaper.shape(&ed.text(), &[], &TextStyle::default(), Some(400.0));
    ed.select_word_at(LogicalPoint::new(px(15.0), px(8.0)), &sh_ed);
    let _ = ed.selection_rects(&sh_ed);
    let mut clip = String::new();
    let _ = ed.handle_key_event(
        KeyCode::ArrowLeft,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        1,
    );
    let _ = ed.handle_key_event(
        KeyCode::ArrowRight,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        1,
    );
    ed.scroll_offset = LogicalPoint::new(px(f32::NAN), crate::math::LogicalPx::ZERO);
    ed.ensure_caret_visible(LogicalSize::new(px(f32::NAN), px(10.0)), &sh_ed);
    ed.scroll_offset = LogicalPoint::new(px(40.0), crate::math::LogicalPx::ZERO);
    ed.move_home(false);
    ed.scroll_pending = true;
    ed.ensure_caret_visible(LogicalSize::new(px(20.0), px(10.0)), &sh_ed);
    ed.set_selection(5, 5, crate::text::shaper::CaretAffinity::Downstream);
    ed.handle_ime(crate::event::ImeEvent::Preedit(Box::new(pre)), 2);
    let _ = (
        ed.display_text_and_spans(),
        ed.buffer_byte_to_display_byte(2),
        ed.buffer_byte_to_display_byte(8),
        ed.display_byte_to_buffer_byte(2),
        ed.display_byte_to_buffer_byte(6),
        ed.display_byte_to_buffer_byte(10),
        ed.effective_display_caret_byte(),
    );
    ed.set_masked(true);
    ed.set_masked(true);
    ed.set_selection(5, 5, crate::text::shaper::CaretAffinity::Downstream);
    ed.handle_ime(
        crate::event::ImeEvent::Preedit(Box::new(crate::event::ImePreedit {
            text: "pq".into(),
            cursor: Some(1..1),
            clauses: smallvec::SmallVec::new(),
            replace_range: None,
        })),
        3,
    );
    let _ = (
        ed.display_text_and_spans(),
        ed.buffer_byte_to_display_byte(2),
        ed.buffer_byte_to_display_byte(8),
        ed.display_byte_to_buffer_byte(2),
        ed.display_byte_to_buffer_byte(16),
        ed.display_byte_to_buffer_byte(25),
        ed.effective_display_caret_byte(),
    );
    let sh_mask = shaper.shape(
        &ed.display_text_and_spans().0,
        &[],
        &TextStyle::default(),
        Some(400.0),
    );
    ed.select_word_at(LogicalPoint::new(px(15.0), px(8.0)), &sh_mask);
    let _ = ed.handle_key_event(
        KeyCode::ArrowLeft,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        4,
    );
    ed.select_word_at(LogicalPoint::new(px(15.0), px(8.0)), &sh_mask);
    let _ = ed.handle_key_event(
        KeyCode::ArrowRight,
        Modifiers::empty(),
        None,
        None,
        &mut clip,
        5,
    );
    ed.set_selection(2, 2, crate::text::shaper::CaretAffinity::Downstream);
    let _ = (
        ed.handle_key_event(
            KeyCode::ArrowLeft,
            Modifiers::CTRL,
            None,
            None,
            &mut clip,
            4,
        ),
        ed.handle_key_event(
            KeyCode::ArrowRight,
            Modifiers::CTRL,
            None,
            None,
            &mut clip,
            5,
        ),
    );
    ed.clear(6);
    ed.clear(7);

    let _ = DecodedImage::from_linear_premul_srgba8(2, 2, Bytes::from_static(&[1, 2]));
    let _ = decode_image_bytes(b"not an image");
    let mut icc_png = Vec::new();
    {
        use image::ImageEncoder;
        let mut enc = image::codecs::png::PngEncoder::new(&mut icc_png);
        let icc = moxcms::ColorProfile::new_srgb().encode().expect("icc");
        let _ = enc.set_icc_profile(icc);
        let _ = enc.write_image(&[100, 150, 200, 255], 1, 1, image::ExtendedColorType::Rgba8);
    }
    let _ = decode_image_bytes(&icc_png);
    let _ = decode_image_bytes(&icc_png[..icc_png.len().min(33)]);
    let _ = decode_image_bytes(&icc_png[..icc_png.len().saturating_sub(4)]);
    let mut raw_jpg = Vec::new();
    {
        use image::ImageEncoder;
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut raw_jpg, 90);
        let _ = enc.write_image(
            &[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255],
            2,
            2,
            image::ExtendedColorType::Rgb8,
        );
    }
    let mut big_png = Vec::new();
    {
        use image::ImageEncoder;
        let enc = image::codecs::png::PngEncoder::new(&mut big_png);
        let px_noise: Vec<u8> = (0..64 * 64 * 4).map(|i| (i * 37) as u8).collect();
        let _ = enc.write_image(&px_noise, 64, 64, image::ExtendedColorType::Rgba8);
    }
    let _ = decode_image_bytes(&raw_jpg[..raw_jpg.len().saturating_sub(4)]);
    let _ = decode_image_bytes(&big_png[..big_png.len().saturating_sub(16)]);
    let mut exif_jpg = Vec::with_capacity(raw_jpg.len() + 36);
    exif_jpg.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
    exif_jpg.extend_from_slice(&34u16.to_be_bytes());
    exif_jpg.extend_from_slice(b"Exif\0\0");
    exif_jpg.extend_from_slice(b"II");
    exif_jpg.extend_from_slice(&42u16.to_le_bytes());
    exif_jpg.extend_from_slice(&8u32.to_le_bytes());
    exif_jpg.extend_from_slice(&1u16.to_le_bytes());
    exif_jpg.extend_from_slice(&274u16.to_le_bytes());
    exif_jpg.extend_from_slice(&3u16.to_le_bytes());
    exif_jpg.extend_from_slice(&1u32.to_le_bytes());
    exif_jpg.extend_from_slice(&6u32.to_le_bytes());
    exif_jpg.extend_from_slice(&0u32.to_le_bytes());
    exif_jpg.extend_from_slice(&raw_jpg[2..]);
    let _ = decode_image_bytes(&exif_jpg);
    let _ = ParsedSvg::parse(b"<not svg");
    let mut rm = ResourceManager::new(1000);
    let _ = rm.load_svg_sync(Bytes::from_static(b"<bad"));
    let svg_id = rm
        .load_svg_sync(Bytes::from_static(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 8 8\"><rect width=\"8\" height=\"8\" fill=\"#fff\"/></svg>",
        ))
        .expect("svg");
    let _ = rm.svg_raster(svg_id, 4, 4);
    let _ = rm.svg_raster(svg_id, 4, 4);
    let _ = rm.svg_raster(svg_id, 6, 6);
    let _ = rm.svg_raster(svg_id, 20, 20);
    let _ = rm.image(ResourceId(999));
    let _ = rm.image(svg_id);
    let raw_px = DecodedImage {
        width: 2,
        height: 2,
        pixels: Bytes::from_static(&[255; 16]),
    };
    let mut rm_ev = ResourceManager::new(16);
    let ev_a = rm_ev.register_decoded_image(raw_px.clone());
    let _ = rm_ev.register_decoded_image(DecodedImage {
        width: 2,
        height: 2,
        pixels: Bytes::from_static(&[123; 16]),
    });
    let _ = rm_ev.image(ev_a);
    let _ = rm_ev.register_decoded_image(raw_px.clone());
    let img_id = rm.register_decoded_image(raw_px.clone());
    let img_id2 = rm.register_decoded_image(DecodedImage {
        width: 2,
        height: 2,
        pixels: Bytes::from_static(&[200; 16]),
    });
    let _ = rm.register_decoded_image(raw_px);
    let _ = (
        rm.image(img_id),
        rm.image(img_id2),
        rm.svg_raster(img_id, 4, 4),
        rm.svg_raster(crate::resources::ResourceId(999), 4, 4),
    );

    let mut cache = IconRasterCache::new(512);
    for &name in IconName::ALL.iter().take(8) {
        let _ = cache.get_or_insert((name, 32), &mut || {
            Arc::new(DecodedImage {
                width: 8,
                height: 8,
                pixels: Bytes::from(vec![255; 256]),
            })
        });
    }
    let _ = Icon::new(IconName::Check);

    let mut win = Window::new(
        WindowId::new(1, 1),
        "kit",
        LogicalSize::new(px(300.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let theme = Theme::from_config(ThemeConfig::default());
    let span = TextSpan {
        start: 0,
        end: 4,
        color: Some(Color::WHITE),
        font_weight: None,
        font_slant: None,
        underline: None,
    };
    let (tip_node, tip_node2) = {
        let mut ctx = UiContext::new(&mut win, Arc::clone(&theme));
        let _ = ctx.portal_root();
        let root_c = ctx.root();
        let row = ctx.mount_box_plain(
            root_c,
            LayoutStyle::default().size(px(120.0), px(40.0)).row(),
        );
        let b1 = ctx.mount_box_plain(row, LayoutStyle::default().size(px(40.0), px(20.0)));
        let b2 = ctx.mount_box_plain(row, LayoutStyle::default().size(px(40.0), px(20.0)));
        ctx.set_tooltip(b1, "tip1");
        ctx.set_tooltip(b2, "tip_b2");
        ctx.set_tooltip_content(
            b1,
            TooltipContent::rich("tip2", vec![span.clone()]).with_tabular_nums(true),
        );
        let noop_cb = || {};
        noop_cb();
        crate::kit::interactive::wire_click_handler(&mut ctx, b1, true, noop_cb);
        (b1, b2)
    };
    let _ = crate::tooltip::resolve_tooltip_content(&win, win.root());
    let mut dummy_r = HeadlessRenderer::new_headless(300, 200, BackendMode::Software).expect("sw");
    let _ = win.step_frame(0.0, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    crate::tooltip::sync_tooltip_style_change(&mut win);
    crate::tooltip::refresh_active_tooltip(&mut win);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.next_timer_deadline_s();
    crate::tooltip::tick_tooltip(&mut win, 0.05);
    crate::tooltip::tick_tooltip(&mut win, 1.0);
    let (_, t_root) = win.active_tooltip().expect("active tip");
    let t_lbl = win.tree().children_slice(t_root)[0];
    let _ = win.tooltip_controller().is_tooltip_node(t_root);
    let _ = win.tooltip_controller().is_tooltip_node(t_lbl);
    let _ = win.step_frame(1.01, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    let tip_rect = win.node_rect(t_root).expect("tip_rect");
    win.set_pointer_transparent(t_root, false);
    let _ = win.set_inherited_patch(
        t_root,
        crate::style::InheritedPatch {
            pointer_events: crate::style::InheritValue::Value(true),
            ..Default::default()
        },
    );
    let _ = win.step_frame(1.015, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: tip_rect.center(),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::tick_tooltip(&mut win, 1.02);
    let dyn_flag = std::rc::Rc::new(std::cell::Cell::new(true));
    let dyn_flag_c = std::rc::Rc::clone(&dyn_flag);
    win.set_dynamic_tooltip(tip_node, move || {
        dyn_flag_c.get().then(|| TooltipContent::plain("dyn_ok"))
    });
    crate::tooltip::refresh_active_tooltip(&mut win);
    dyn_flag.set(false);
    crate::tooltip::refresh_active_tooltip(&mut win);
    dyn_flag.set(true);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::tick_tooltip(&mut win, 2.5);
    win.set_dynamic_tooltip(tip_node2, || None);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::dismiss_tooltip(&mut win, true);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerLeave);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::tick_tooltip(&mut win, 4.0);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::sync_tooltip_style_change(&mut win);
    win.set_tooltip(tip_node, Some("tip_changed".into()));
    crate::tooltip::refresh_active_tooltip(&mut win);
    win.set_tooltip(tip_node, Some("".into()));
    crate::tooltip::refresh_active_tooltip(&mut win);
    crate::tooltip::mount_tooltip_nodes(&mut win, tip_node, TooltipContent::plain("vis_rm"), false);
    let (_, tr_rm) = win.active_tooltip().expect("tip rm");
    win.remove_node(tr_rm);
    win.set_tooltip(tip_node, Some("tip1_back".into()));
    win.set_tooltip(tip_node2, Some("warm_tip".into()));
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::tick_tooltip(&mut win, 5.0);
    crate::tooltip::dismiss_tooltip(&mut win, true);
    win.set_dynamic_tooltip(tip_node2, || None);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    win.set_tooltip(tip_node2, Some("warm_tip".into()));
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::tick_tooltip(&mut win, 8.0);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(200.0), px(200.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerLeave);
    crate::tooltip::tick_tooltip(&mut win, 2.0);
    crate::tooltip::mount_tooltip_nodes(&mut win, tip_node2, TooltipContent::plain("vis"), false);
    let _ = win.step_frame(2.01, 0.016, &mut shaper, &mut atlas, &mut dummy_r);
    crate::tooltip::tick_tooltip(&mut win, 2.02);
    win.set_tooltip_content(tip_node2, None);
    crate::tooltip::mount_tooltip_nodes(&mut win, tip_node, TooltipContent::plain("vis_b"), false);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::dismiss_tooltip(&mut win, true);
    win.set_tooltip(tip_node2, Some("warm_tip2".into()));
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::dismiss_tooltip(&mut win, true);
    win.set_tooltip_content(tip_node2, None);
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    let _ = win.handle_input(&InputKind::PointerMove {
        position: LogicalPoint::new(px(60.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    crate::tooltip::mount_tooltip_nodes(&mut win, tip_node2, TooltipContent::plain("vis2"), true);
    win.remove_node(tip_node2);
    let tip_lbl = win
        .create_text(
            win.root(),
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent {
                text: "a".into(),
                spans: Vec::new(),
                style_override: None,
                version: 1,
            },
        )
        .expect("lbl");
    let win_root = win.root();
    let c1 = TooltipContent::plain("same");
    let c2 = TooltipContent::rich("same", vec![span]);
    let c3 = TooltipContent::plain("changed");
    apply_visible_tooltip_content(&mut win, win_root, win_root, tip_lbl, &c1, c1.clone());
    apply_visible_tooltip_content(&mut win, win_root, win_root, tip_lbl, &c1, c2);
    apply_visible_tooltip_content(&mut win, win_root, win_root, tip_lbl, &c1, c3);
    assert!(win.tree().is_alive(win_root));
    assert!(!win.tree().is_alive(tip_node2));
    assert_eq!(
        win.texts().get(tip_lbl).map(|t| t.text.as_str()),
        Some("changed")
    );
}

#[doc(hidden)]
pub fn verify_window_interaction_headless() {
    use std::{cell::Cell, rc::Rc};

    use accesskit::{Action, ActionData, ActionRequest, NodeId as A11yId, TreeId};

    use crate::{
        a11y::to_a11y_id,
        animation::PropertyKind,
        app::LocalLayer,
        interaction::{PopupAlign, PopupKind, PopupPlacement, PopupSide},
        kit::context::UiContext,
        render::types::{RenderDamage, RendererBackend},
        style::{InheritValue, InheritedPatch, LayoutStyle, VisualStyle},
        text::shaper::{TextContent, TextShaper, TextSpan},
        theme::{Theme, ThemeConfig},
        tree::{FocusPolicy, ScrollAxes},
    };

    let bad_img = RgbaImage {
        width: 4,
        height: 4,
        pixels: vec![0; 4],
    };
    let _ = bad_img.pixel_at(99, 99);
    let _ = bad_img.save_png(std::path::Path::new("kytrix_bad.png"));
    let _ = bad_img.save_png(std::env::temp_dir().join("kytrix_bad.png"));
    let ok_img = RgbaImage {
        width: 1,
        height: 1,
        pixels: vec![255; 4],
    };
    let _ = ok_img.save_png(std::env::temp_dir());
    let _ = ok_img.region_stats(0, 0, 0, 0, [0, 0, 0, 0], 0);
    let _ = ok_img.diff(&bad_img, 0);

    let mut h_sw = HeadlessApp::new(HeadlessBackend::Software);
    let w_sw = h_sw
        .create_window(
            "sw",
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .expect("sw win");
    {
        let win_sw = h_sw.window_mut(w_sw).expect("sw");
        let r_sw = win_sw.root();
        let _ = win_sw.create_image(
            r_sw,
            crate::tree::ImageNodeId(1),
            LayoutStyle::default().size(px(8.0), px(8.0)),
            VisualStyle::default(),
            crate::resources::ImageContent::new(
                crate::resources::ResourceId(1),
                std::sync::Arc::new(crate::resources::DecodedImage {
                    width: 2,
                    height: 2,
                    pixels: bytes::Bytes::from_static(&[255; 16]),
                }),
            ),
        );
    }
    let _ = h_sw.window(w_sw).map(dump_dom_nodes);
    let _ = h_sw.advance_to(w_sw, -1.0, 0.0);
    let _ = h_sw.advance_to(w_sw, 0.05, 16.0);
    let _ = h_sw.render_to_image(w_sw, 16.0);
    let bad_wid = WindowId::new(99, 99);
    let _ = h_sw.advance_to(bad_wid, 1.0, 16.0);
    let _ = h_sw.render_to_image(bad_wid, 16.0);
    h_sw.resize_window(
        w_sw,
        LogicalSize::new(px(100.0), px(70.0)),
        ScaleFactor::new(1.25),
    );
    h_sw.resize_window(
        bad_wid,
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    let _ = h_sw.trim_idle_resources(w_sw);
    let _ = h_sw.trim_idle_resources(bad_wid);
    let _ = h_sw.readback(bad_wid);
    let _ = h_sw.attach_renderer(w_sw, Err(RenderError::NoAdapter));
    let _ = HeadlessApp::new(HeadlessBackend::Hardware).create_window(
        "hw",
        LogicalSize::new(px(32.0), px(32.0)),
        ScaleFactor::ONE,
    );

    let mut app = App::new();
    let wid = app.create_window(
        "win",
        LogicalSize::new(px(400.0), px(300.0)),
        ScaleFactor::ONE,
    );
    let mut shaper = TextShaper::new();
    struct MockSkipRenderer;
    impl RendererBackend for MockSkipRenderer {
        fn backend_name(&self) -> &'static str {
            "mock-skip"
        }
        fn completed_fence(&self) -> u64 {
            0
        }
        fn render_frame(
            &mut self,
            _: &crate::scene::DisplayList,
            _: &crate::animation::MotionTable,
            _: &mut crate::text::atlas::GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Ok(RenderStats {
                skipped: true,
                ..Default::default()
            })
        }
        fn render_motion_only(
            &mut self,
            dl: &crate::scene::DisplayList,
            m: &crate::animation::MotionTable,
            a: &mut crate::text::atlas::GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.render_frame(dl, m, a)
        }
        fn set_frame_damage(&mut self, _: RenderDamage) {}
        fn set_in_modal_loop(&mut self, _: bool) {}
        fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
            Ok(())
        }
        fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
            Ok(())
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::NoAdapter)
        }
    }
    let _ = app.step_window_with(WindowId::new(88, 1), 0.0, 0.016, &mut MockSkipRenderer);
    let _ = app.step_window_with(wid, 0.0, 0.016, &mut MockSkipRenderer);
    {
        let mut mr = MockSkipRenderer;
        let _ = mr.backend_name();
        mr.set_frame_damage(crate::render::types::RenderDamage::Full);
        mr.set_in_modal_loop(false);
        let _ = mr.resize_surface(1, 1);
        let _ = mr.trim_idle_resources();
        let _ = mr.readback();
        let _ = mr.render_motion_only(
            &crate::scene::DisplayList::default(),
            &crate::animation::MotionTable::default(),
            &mut crate::text::atlas::GlyphAtlas::new(64, 1),
        );
    }

    let theme = Theme::from_config(ThemeConfig::default());
    let mut pacer = crate::app::FramePacer::new(0.0);
    pacer.set_refresh_rate_hz(0.0);
    pacer.set_refresh_rate_hz(120.0);
    assert!(pacer.is_active());
    let _ = pacer.next_deadline_s(f64::NAN, false);
    pacer.record_rendered(f64::NAN, 0.0);
    pacer.record_rendered(0.1, 16.0);
    pacer.request_redraw();
    let _ = pacer.next_deadline_s(0.105, false);
    let _ = pacer.next_deadline_s(1.0, false);

    struct MockErrRenderer;
    impl RendererBackend for MockErrRenderer {
        fn backend_name(&self) -> &'static str {
            "mock-err"
        }
        fn completed_fence(&self) -> u64 {
            0
        }
        fn render_frame(
            &mut self,
            _: &crate::scene::DisplayList,
            _: &crate::animation::MotionTable,
            _: &mut crate::text::atlas::GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Err(RenderError::NoAdapter)
        }
        fn render_motion_only(
            &mut self,
            _: &crate::scene::DisplayList,
            _: &crate::animation::MotionTable,
            _: &mut crate::text::atlas::GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Err(RenderError::NoAdapter)
        }
        fn set_frame_damage(&mut self, _: RenderDamage) {}
        fn set_in_modal_loop(&mut self, _: bool) {}
        fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
            Ok(())
        }
        fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
            Ok(())
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::NoAdapter)
        }
    }
    let mut err_r = MockErrRenderer;
    let _ = err_r.backend_name();
    let _ = err_r.readback();
    let empty_dl = crate::scene::DisplayList::default();
    let empty_mt = crate::animation::MotionTable::default();
    let mut tmp_atlas = crate::text::atlas::GlyphAtlas::new(64, 1);
    let _ = err_r.render_motion_only(&empty_dl, &empty_mt, &mut tmp_atlas);
    err_r.set_in_modal_loop(false);
    let _ = err_r.resize_surface(1, 1);
    let _ = err_r.trim_idle_resources();
    let _ = app.step_window_with(wid, 0.0, 0.016, &mut err_r);

    let dead_node = NodeId::new(999, 1, 0);
    let mut atlas_w = crate::text::atlas::GlyphAtlas::new(256, 2);
    let mut sw_w = HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("sw_w");

    let w = app.window_mut(wid).expect("win");
    let _ = w.next_timer_deadline_s();
    let root = w.root();
    let _ = w.create_text(
        dead_node,
        UiContext::alloc_text_id(),
        LayoutStyle::default(),
        VisualStyle::default(),
        TextContent {
            text: "".into(),
            spans: Vec::new(),
            style_override: None,
            version: 1,
        },
    );
    let _ = w.create_chart(
        dead_node,
        crate::tree::ChartNodeId(1),
        LayoutStyle::default(),
        VisualStyle::default(),
        crate::chart::ChartContent::default(),
    );
    let img_dec = std::sync::Arc::new(crate::resources::DecodedImage {
        width: 4,
        height: 2,
        pixels: bytes::Bytes::from_static(&[255; 32]),
    });
    let _ = w.create_image(
        dead_node,
        crate::tree::ImageNodeId(10),
        LayoutStyle::default(),
        VisualStyle::default(),
        crate::resources::ImageContent::new(crate::resources::ResourceId(50), img_dec.clone()),
    );
    let _ = w.reparent(dead_node, root);
    let box_a = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(120.0), px(80.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("box_a");
    let box_b = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(120.0), px(80.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("box_b");
    let box_c = w
        .create_node(
            box_a,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(40.0), px(20.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("box_c");
    let _ = w.reparent(box_b, box_a);
    let _ = w.reorder_child(box_a, box_b, 0);
    let _ = w.reorder_child(box_a, box_c, 0);
    let _ = w.set_inherited_patch(
        dead_node,
        InheritedPatch {
            visible: InheritValue::Value(true),
            ..Default::default()
        },
    );
    let _ = w.set_inherited_patch(
        box_a,
        InheritedPatch {
            visible: InheritValue::Value(true),
            ..Default::default()
        },
    );
    let _ = w.set_inherited_patch(
        box_a,
        InheritedPatch {
            visible: InheritValue::Value(true),
            ..Default::default()
        },
    );
    let _ = w.snapped_device_rect(dead_node);
    w.set_local_layer(w.portal_root(), LocalLayer::Hud);
    w.set_local_layer(box_a, LocalLayer::Raised);
    w.set_popup_root(dead_node, true);
    w.set_a11y_hidden(dead_node, true);
    w.set_a11y_hidden(box_b, true);
    w.set_a11y_hidden(box_b, false);
    w.set_tooltip_content(box_a, None);
    let _ = w.snapped_device_rect(box_a);
    w.interaction_mut().set_clock(f64::NAN);
    w.release_pointer(box_a);
    w.set_state_style(box_a, crate::style::NodeStateStyle::default());
    w.flush_layout(&mut shaper);
    let empty_img_node = w
        .create_node(
            root,
            NodeKind::Image(crate::tree::ImageNodeId(98)),
            std::rc::Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("empty_img_node");
    let no_txt_node = w
        .create_node(
            root,
            NodeKind::Text(UiContext::alloc_text_id()),
            std::rc::Rc::new(LayoutStyle::default()),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("no_txt_node");
    let no_txt_ed_node = w
        .create_node(
            root,
            NodeKind::Text(UiContext::alloc_text_id()),
            std::rc::Rc::new(LayoutStyle::default().size(px(40.0), px(20.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("no_txt_ed_node");
    w.insert_editor(no_txt_ed_node, crate::text::edit::TextEditor::new());
    let zero_img = std::sync::Arc::new(crate::resources::DecodedImage {
        width: 0,
        height: 0,
        pixels: bytes::Bytes::new(),
    });
    let zero_img_node = w
        .create_image(
            root,
            crate::tree::ImageNodeId(99),
            LayoutStyle::default().height(px(8.0)),
            VisualStyle::default(),
            crate::resources::ImageContent::new(crate::resources::ResourceId(99), zero_img),
        )
        .expect("zero_img");
    let sized_img_node = w
        .create_image(
            root,
            crate::tree::ImageNodeId(100),
            LayoutStyle::default().size(px(12.0), px(12.0)),
            VisualStyle::default(),
            crate::resources::ImageContent::new(crate::resources::ResourceId(51), img_dec.clone()),
        )
        .expect("sized_img");
    let _ = crate::app::measure_leaf(
        w.interaction_tree_scroll_mut().1,
        &crate::text::shaper::TextStore::default(),
        &Default::default(),
        &mut shaper,
        sized_img_node,
        NodeKind::Image(crate::tree::ImageNodeId(100)),
        taffy::Size {
            width: Some(10.0),
            height: Some(10.0),
        },
        taffy::Size {
            width: taffy::AvailableSpace::Definite(10.0),
            height: taffy::AvailableSpace::Definite(10.0),
        },
    );
    let mut dead_target_ed = crate::text::edit::TextEditor::with_text("dt");
    dead_target_ed.target_text_node = Some(dead_node);
    w.insert_editor(box_c, dead_target_ed);
    w.sync_editor_visuals(box_c);
    w.editors_mut().remove(&box_c);
    let _ = (
        empty_img_node,
        no_txt_node,
        no_txt_ed_node,
        zero_img_node,
        sized_img_node,
    );

    let txt = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent {
                text: "abc".into(),
                spans: Vec::new(),
                style_override: None,
                version: 1,
            },
        )
        .expect("txt");
    let txt_empty = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent {
                text: "".into(),
                spans: Vec::new(),
                style_override: None,
                version: 1,
            },
        )
        .expect("txt_empty");
    let spans = vec![TextSpan {
        start: 0,
        end: 3,
        color: Some(theme.palette.accent),
        font_weight: None,
        font_slant: None,
        underline: None,
    }];
    w.update_text_spans_paint_only(box_a, spans.clone());
    w.update_text_spans_paint_only(txt, spans.clone());
    w.update_text_spans_paint_only(txt, spans);
    w.set_text_color(box_a, theme.palette.text_primary);
    w.set_text_color(txt, theme.palette.text_primary);
    let _ = w.set_motion_scalar(dead_node, PropertyKind::Opacity, 0.5);
    let _ = w.set_motion_scalar(box_a, PropertyKind::Opacity, 0.5);
    let _ = w.set_motion_scalar(box_a, PropertyKind::Opacity, 0.5);
    let _ = w.clear_motion_property(box_a, PropertyKind::Opacity);
    let _ = w.clear_motion_property(box_a, PropertyKind::Opacity);
    let _ = w.animate_scalar(
        Some(box_a),
        PropertyKind::Opacity,
        0.0,
        1.0,
        crate::animation::TransitionCurve::Timed {
            duration_s: 0.05,
            easing: crate::animation::Easing::Linear,
            repeat: crate::animation::RepeatMode::Once,
        },
        0.0,
    );
    let _ = w.has_active_animations();
    let _ = w.animate_scalar(
        None,
        PropertyKind::Opacity,
        0.0,
        1.0,
        crate::animation::TransitionCurve::Timed {
            duration_s: 0.1,
            easing: crate::animation::Easing::Linear,
            repeat: crate::animation::RepeatMode::Once,
        },
        0.0,
    );
    let _ = w.animate_scalar_phase_locked(
        None,
        PropertyKind::Opacity,
        0.0,
        1.0,
        1.0,
        crate::animation::Easing::Linear,
    );
    let _ = w.animate_color(
        None,
        PropertyKind::Fill,
        Color::BLACK,
        Color::WHITE,
        0.1,
        crate::animation::Easing::Linear,
        crate::animation::RepeatMode::Once,
        0.0,
    );

    let img_dec_dup = std::sync::Arc::new(crate::resources::DecodedImage {
        width: img_dec.width,
        height: img_dec.height,
        pixels: img_dec.pixels.clone(),
    });
    let img_a = w
        .create_image(
            root,
            crate::tree::ImageNodeId(11),
            LayoutStyle::default(),
            VisualStyle::default(),
            crate::resources::ImageContent::new(crate::resources::ResourceId(51), img_dec_dup),
        )
        .expect("img_a");
    let img_b = w
        .create_image(
            root,
            crate::tree::ImageNodeId(12),
            LayoutStyle::default().width(px(8.0)),
            VisualStyle::default(),
            crate::resources::ImageContent::new(crate::resources::ResourceId(51), img_dec.clone()),
        )
        .expect("img_b");
    let img_c = w
        .create_image(
            root,
            crate::tree::ImageNodeId(13),
            LayoutStyle::default().height(px(8.0)),
            VisualStyle::default(),
            crate::resources::ImageContent::new(crate::resources::ResourceId(51), img_dec),
        )
        .expect("img_c");
    let _ = (txt_empty, img_a, img_b, img_c);

    let sc_node = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(
                LayoutStyle::default()
                    .size(px(80.0), px(40.0))
                    .overflow_scroll(),
            ),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc");
    w.enable_scroll(sc_node, ScrollAxes::Both);
    let sc_horiz = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(
                LayoutStyle::default()
                    .size(px(80.0), px(40.0))
                    .overflow_scroll(),
            ),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc_h");
    w.enable_scroll(sc_horiz, ScrollAxes::Horizontal);
    let sc_h_child = w
        .create_node(
            sc_horiz,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(200.0), px(20.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc_hc");
    let sc_child = w
        .create_node(
            sc_node,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(200.0), px(200.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc_child");
    let sc_deep = w
        .create_node(
            sc_child,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc_deep");
    let obs_ran = Rc::new(Cell::new(false));
    let obs_flag = Rc::clone(&obs_ran);
    fn noop_scroll_obs(st: &crate::tree::ScrollState, win: &mut Window) {
        let _ = (st, win);
    }
    noop_scroll_obs(&crate::tree::ScrollState::default(), w);
    w.on_scroll_change(dead_node, noop_scroll_obs);
    w.on_scroll_change(sc_node, move |_, win| {
        if !obs_flag.replace(true) {
            let _ =
                win.set_layout_style(sc_child, LayoutStyle::default().size(px(210.0), px(210.0)));
            let _ = win.set_text(txt, "obs2");
            win.on_scroll_change(sc_node, noop_scroll_obs);
        }
    });
    w.flush_layout(&mut shaper);
    let _ = w.node_geometry(NodeId::new(1, 99, 0));
    let _ = w.flush_layout(&mut shaper);
    let sc_killer = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc_killer");
    let sc_victim = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc_victim");
    let sc_self_rm = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc_self_rm");
    w.enable_scroll(sc_killer, ScrollAxes::Both);
    w.enable_scroll(sc_victim, ScrollAxes::Both);
    w.enable_scroll(sc_self_rm, ScrollAxes::Both);
    w.on_scroll_change(sc_killer, move |_, win| {
        win.remove_node(sc_victim);
    });
    w.on_scroll_change(sc_victim, noop_scroll_obs);
    w.on_scroll_change(sc_self_rm, move |_, win| {
        win.remove_node(sc_self_rm);
    });
    {
        let scroll = &mut w.interaction_tree_scroll_mut().2;
        scroll.mark_mutated(sc_killer);
        scroll.mark_mutated(sc_victim);
        scroll.mark_mutated(sc_self_rm);
    }
    w.flush_scroll_observers();
    w.remove_node(sc_killer);
    w.blur_focus();
    w.flush_layout(&mut shaper);
    w.capture_pointer(box_a);
    w.flush_layout(&mut shaper);
    w.release_pointer(box_a);
    let sc_rm = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("sc_rm");
    w.enable_scroll(sc_rm, ScrollAxes::Both);
    w.interaction_tree_scroll_mut().2.mark_mutated(sc_rm);
    w.interaction_tree_scroll_mut().2.remove_node(sc_rm);
    w.flush_scroll_observers();
    w.remove_node(sc_rm);
    let _ = w.set_scroll_offset(dead_node, LogicalPoint::ZERO);
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(10.0), px(10.0)));
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(10.0), px(10.0)));
    let _ = w.set_scroll_offset(sc_horiz, LogicalPoint::new(px(1.0), px(0.0)));
    w.restore_scroll_offset(dead_node, LogicalPoint::ZERO);
    let _ = w.snapped_device_rect(sc_node);

    fn noop_lay_obs(geom: &crate::tree::LayoutGeometry, win: &mut Window) {
        let _ = (geom, win);
    }
    w.on_layout_change(dead_node, noop_lay_obs);
    let lay_hidden = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().display_none()),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("lay_hidden");
    w.on_layout_change(lay_hidden, noop_lay_obs);
    let lay_self_rm = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("lay_self_rm");
    w.on_layout_change(lay_self_rm, move |_, win| {
        win.remove_node(lay_self_rm);
    });
    let lay_add_obs = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(16.0), px(16.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("lay_add_obs");
    w.on_layout_change(lay_add_obs, move |_, win| {
        win.on_layout_change(lay_add_obs, noop_lay_obs);
    });
    w.flush_layout(&mut shaper);
    w.remove_node(lay_hidden);
    w.remove_node(lay_add_obs);
    let (mut zero_size_seg, mut sc_seg, mut anim_seg) = {
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let mut pct_lay = LayoutStyle::default();
        pct_lay.taffy.padding.left = taffy::style::LengthPercentage::percent(0.05);
        pct_lay.taffy.padding.right = taffy::style::LengthPercentage::percent(0.05);
        let sa_auto_outer = crate::controls::navigation::ScrollArea::new()
            .layout(pct_lay)
            .mount(&mut ctx, root)
            .outer();
        let empty_seg = crate::controls::button::SegmentedControl::new(Vec::new(), 0)
            .disabled(true)
            .mount(&mut ctx, root);
        let zero_seg = crate::controls::button::SegmentedControl::new(
            vec![crate::controls::button::SegmentedOption::new("z", "Z")],
            0,
        )
        .mount(&mut ctx, root);
        let _ = crate::controls::tabs::underline_tab_container_layout(
            &theme,
            crate::theme::ControlSize::Xs,
            true,
        );
        let _ =
            crate::controls::tabs::underline_tab_item_layout(crate::theme::ControlSize::Xs, true);
        let _ = crate::controls::tabs::underline_tab_visual(&theme, true, true);
        let _ = crate::controls::tabs::underline_tab_visual(&theme, false, true);
        let _ = crate::controls::tabs::underline_tab_state_style(&theme, true);
        let _ = crate::controls::tabs::underline_tab_state_style(&theme, false);
        let _ = crate::controls::tabs::underline_tab_indicator_layout();
        let _ = crate::controls::tabs::underline_tab_indicator_visual(&theme, true);
        let _ = crate::controls::tabs::underline_tab_indicator_visual(&theme, false);
        crate::controls::tabs::animate_underline_tab_indicator(
            ctx.window,
            &theme,
            sa_auto_outer,
            false,
            false,
        );
        let zero_box = ctx.mount_box_plain(root, LayoutStyle::default().display_none());
        let mut zero_size_seg = crate::controls::button::SegmentedControl::new(
            vec![
                crate::controls::button::SegmentedOption::new("a", "A"),
                crate::controls::button::SegmentedOption::new("b", "B"),
            ],
            0,
        )
        .mount(&mut ctx, zero_box);
        zero_size_seg.set_selected(ctx.window, 1, &theme);
        let mut sc_seg = crate::controls::button::SegmentedControl::new(
            vec![
                crate::controls::button::SegmentedOption::new("s1", "S1"),
                crate::controls::button::SegmentedOption::new("s2", "S2"),
            ],
            0,
        )
        .mount(&mut ctx, sc_node);
        let mut anim_seg = crate::controls::button::SegmentedControl::new(
            vec![
                crate::controls::button::SegmentedOption::new("x", "X"),
                crate::controls::button::SegmentedOption::new("y", "Y"),
            ],
            0,
        )
        .mount(&mut ctx, root);
        let _ = (
            empty_seg,
            zero_seg,
            &mut zero_size_seg,
            &mut sc_seg,
            &mut anim_seg,
        );
        (zero_size_seg, sc_seg, anim_seg)
    };
    w.flush_layout(&mut shaper);
    let _ = zero_size_seg.set_selected(w, 0, &theme);
    let _ = sc_seg.set_selected(w, 1, &theme);
    let _ = anim_seg.set_selected(w, 1, &theme);
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(0.0), px(4.0)));

    let scope = crate::reactive::ScopeId::new(0, 1);
    let scope2 = crate::reactive::ScopeId::new(1, 1);
    w.bind_scope(box_a, scope);
    w.bind_scope(box_a, scope);
    w.bind_scope(box_a, scope2);
    w.bind_scope(dead_node, scope);
    let _ = w.take_disposed_scopes();

    w.set_focus_policy(box_a, FocusPolicy::TabStop);
    w.set_focus_policy(box_b, FocusPolicy::TabStop);
    w.focus_node(box_a, false);
    w.focus_node(box_a, false);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::SHIFT,
    });
    let _ = w.handle_input(&InputKind::PointerCancel);
    w.capture_pointer(dead_node);
    w.capture_pointer(box_a);
    let _ = w.handle_input(&InputKind::PointerCancel);
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::SHIFT,
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(4.0))),
        phase: ScrollPhase::Update,
        modifiers: Modifiers::SHIFT,
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        delta: ScrollDelta::Pages { x: 0.0, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::SHIFT,
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::WindowFocusChanged { focused: false });
    let _ = w.handle_input(&InputKind::PointerLeave);

    let ed_end = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent {
                text: "".into(),
                spans: Vec::new(),
                style_override: Some(
                    crate::text::shaper::TextStyle::default()
                        .with_align(crate::text::shaper::TextAlign::End),
                ),
                version: 1,
            },
        )
        .expect("ed_end");
    let ed_ctr = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent {
                text: "".into(),
                spans: Vec::new(),
                style_override: Some(
                    crate::text::shaper::TextStyle::default()
                        .with_align(crate::text::shaper::TextAlign::Center),
                ),
                version: 1,
            },
        )
        .expect("ed_ctr");
    let ed_str = w
        .create_text(
            box_a,
            UiContext::alloc_text_id(),
            LayoutStyle::default().size(px(80.0), px(24.0)),
            VisualStyle::default(),
            TextContent {
                text: "".into(),
                spans: Vec::new(),
                style_override: None,
                version: 1,
            },
        )
        .expect("ed_str");
    for (en, txt_init) in [(ed_end, "end"), (ed_ctr, ""), (ed_str, "")] {
        w.set_focus_policy(en, FocusPolicy::TabStop);
        w.insert_editor(en, crate::text::edit::TextEditor::with_text(txt_init));
    }
    w.focus_node(ed_ctr, true);
    w.step_frame(0.0, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    w.focus_node(ed_end, true);
    w.set_editor_text(ed_end, "end");
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::End,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.focused_editor_ime_snapshot();
    w.step_frame(0.0, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    let g_ed_end = w.node_geometry(ed_end).expect("ed_end geom");
    let ep = LogicalPoint::new(
        px(g_ed_end.world_rect.origin.x.0 + 2.0),
        px(g_ed_end.world_rect.origin.y.0 + 4.0),
    );
    w.focus_editor_at(ed_end, ep, false, 2);
    w.focus_editor_at(ed_end, ep, false, 3);
    w.release_pointer(ed_end);
    w.focus_node(ed_ctr, true);
    w.set_editor_text(ed_ctr, "ctr");
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::End,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    w.step_frame(0.0, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    w.set_editor_text(ed_end, "");
    w.focus_node(ed_end, true);
    w.step_frame(0.0, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    w.focus_node(ed_str, true);
    w.step_frame(0.0, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    w.set_focus_policy(txt, FocusPolicy::TabStop);
    w.focus_node(txt, true);
    w.insert_editor(txt, crate::text::edit::TextEditor::with_text("hello world"));
    w.set_editor_text(dead_node, "x");
    w.set_editor_text(txt, "hello world");
    w.sync_editor_visuals(dead_node);
    w.focus_editor_at(dead_node, LogicalPoint::ZERO, false, 1);
    w.focus_editor_at(txt, LogicalPoint::new(px(2.0), px(4.0)), false, 2);
    w.focus_editor_at(txt, LogicalPoint::new(px(2.0), px(4.0)), false, 3);
    w.clear_editor(dead_node, false);
    w.clear_editor(txt, true);
    w.clear_editor(txt, false);
    w.set_editor_text(txt, "masked");
    w.editors_mut()
        .get_mut(&txt)
        .expect("txt ed")
        .set_masked(true);
    let _ = w.focused_editor_ime_snapshot();
    let _ = w.handle_input(&InputKind::WindowFocusChanged { focused: false });
    w.step_frame(0.0, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    w.step_frame(0.6, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();

    for act in [
        (Action::Focus, None),
        (Action::Click, None),
        (Action::SetValue, None),
        (Action::SetValue, Some(ActionData::Value("x".into()))),
        (Action::ReplaceSelectedText, None),
        (
            Action::ReplaceSelectedText,
            Some(ActionData::Value("y".into())),
        ),
        (Action::ScrollIntoView, None),
        (Action::ScrollUp, None),
        (Action::ScrollDown, None),
        (Action::ScrollLeft, None),
        (Action::ScrollRight, None),
        (Action::Collapse, None),
    ] {
        let _ = w.handle_a11y_action(ActionRequest {
            action: act.0,
            target_tree: TreeId::ROOT,
            target_node: to_a11y_id(txt),
            data: act.1,
        });
    }
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::ReplaceSelectedText,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_a),
        data: Some(ActionData::Value("z".into())),
    });
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(120.0), px(120.0)));
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::ScrollIntoView,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(sc_deep),
        data: None,
    });
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::ZERO);
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::ScrollIntoView,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(sc_deep),
        data: None,
    });
    let rm_a11y = w
        .create_box(
            root,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("rm_a11y");
    w.remove_node(rm_a11y);
    let _ = w
        .interaction_tree_scroll_mut()
        .1
        .node_id_from_index(rm_a11y.index());
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(rm_a11y),
        data: None,
    });
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: A11yId(0),
        data: None,
    });
    let _ = w.set_inherited_patch(
        box_b,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    );
    w.flush_layout(&mut shaper);
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_b),
        data: None,
    });

    w.set_canvas_backdrop(Some(crate::style::CanvasBackdrop {
        base: Color::BLACK,
        spotlight: crate::style::AmbientSpotlight {
            origin_norm: crate::math::Vec2::new(0.2, 0.2),
            spread_norm: crate::math::Vec2::new(0.4, 0.4),
            color: Color::WHITE,
            core_intensity: 0.5,
            glow_intensity: 0.3,
            falloff_power: 1.6,
        },
        frost: crate::style::ProgressiveFrost {
            top_height: px(40.0),
            bottom_height: px(40.0),
            top_tint: Color::WHITE,
            top_diffusion: 0.5,
            bottom_bounce: Color::BLACK,
            bottom_bounce_intensity: 0.2,
            bottom_arch: 0.3,
            top_rim: 0.2,
            bottom_rim: 0.2,
            rim_width: px(1.5),
            grain: 0.02,
        },
    }));
    let _ = w.step_frame(0.7, 0.016, &mut shaper, &mut atlas_w, &mut sw_w);
    let _ = w.set_visual_style(box_a, VisualStyle::default().with_background(Color::BLACK));
    let _ = w.step_frame(0.8, 0.016, &mut shaper, &mut atlas_w, &mut sw_w);

    let (mid, mroot) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: false },
        Some(PopupPlacement {
            anchor: crate::math::LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Left,
            align: PopupAlign::End,
            offset: 4.0,
            margin: 4.0,
        }),
        true,
        LayoutStyle::default().size(px(40.0), px(40.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(box_a),
        data: None,
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(2.0), px(2.0)),
        delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Escape,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = w.dismiss_overlay(mid);
    let _ = w.handle_input(&InputKind::PointerEnter {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        modifiers: Modifiers::empty(),
    });
    w.capture_pointer(box_a);
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::PointerUp {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    w.release_pointer(box_a);
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(10.0), px(10.0)),
        delta: ScrollDelta::Pixels(LogicalPoint::new(px(3.0), px(0.0))),
        phase: ScrollPhase::Update,
        modifiers: Modifiers::SHIFT,
    });
    w.resize(LogicalSize::new(px(400.0), px(2000.0)), w.scale());
    let _ = w.set_layout_style(
        sc_deep,
        LayoutStyle::default()
            .size(px(20.0), px(20.0))
            .margin(crate::math::LogicalEdges {
                top: px(160.0),
                right: px(0.0),
                bottom: px(0.0),
                left: px(0.0),
            }),
    );
    w.set_focus_policy(sc_deep, FocusPolicy::TabStop);
    w.step_frame(0.85, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    let sg = w.node_geometry(sc_node).expect("sc geom");
    let sp = LogicalPoint::new(
        px(sg.world_rect.origin.x.0 + 5.0),
        px(sg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: sp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let shg = w.node_geometry(sc_horiz).expect("sch geom");
    let shp = LogicalPoint::new(
        px(shg.world_rect.origin.x.0 + 5.0),
        px(shg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: shp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Scroll {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let sc_vert = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_vert");
    let sc_v_child = w
        .create_box(
            sc_vert,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_v_child");
    w.enable_scroll(sc_vert, ScrollAxes::Vertical);
    let sc_h_outer = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_h_outer");
    let sc_v_inner = w
        .create_box(
            sc_h_outer,
            LayoutStyle::default()
                .size(px(200.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_v_inner");
    let sc_v_leaf = w
        .create_box(
            sc_v_inner,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_v_leaf");
    w.enable_scroll(sc_h_outer, ScrollAxes::Horizontal);
    w.enable_scroll(sc_v_inner, ScrollAxes::Vertical);
    w.step_frame(0.855, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    let svg = w.node_geometry(sc_vert).expect("scv geom");
    let svp = LogicalPoint::new(
        px(svg.world_rect.origin.x.0 + 5.0),
        px(svg.world_rect.origin.y.0 + 5.0),
    );
    let _ = w.handle_input(&InputKind::Scroll {
        position: svp,
        delta: ScrollDelta::Pages { x: 0.5, y: 0.5 },
        phase: ScrollPhase::Update,
        modifiers: Modifiers::empty(),
    });
    let _ = sc_v_child;
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::new(px(0.0), px(170.0)));
    {
        let (_, tree, scroll) = w.interaction_tree_scroll_mut();
        let _ = crate::interaction::reveal_node(tree, scroll, sc_child);
    }
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::ZERO);
    let _ = w.handle_a11y_action(ActionRequest {
        action: Action::ScrollIntoView,
        target_tree: TreeId::ROOT,
        target_node: to_a11y_id(sc_deep),
        data: None,
    });
    let _ = w.set_scroll_offset(sc_node, LogicalPoint::ZERO);
    {
        let (_, tree, scroll) = w.interaction_tree_scroll_mut();
        let _ = crate::interaction::reveal_node(tree, scroll, dead_node);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_node), 0.0, 0.00005);
        let _ = crate::interaction::reveal_node(tree, scroll, sc_deep);
        let _ = crate::interaction::route_scroll(tree, scroll, None, 0.0, 0.0);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_node), f32::NAN, f32::NAN);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_node), f32::NAN, 1.0);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_deep), 500.0, 500.0);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_v_leaf), 10.0, 10.0);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_v_leaf), 10.0, 0.0);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_h_child), 0.0, 0.00001);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_h_child), 0.0, 10.0);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_h_child), 0.0, 500.0);
        let _ = crate::interaction::route_scroll(tree, scroll, Some(sc_h_child), 0.0, 500.0);
    }
    let tab_trap = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(120.0)),
            VisualStyle::default(),
        )
        .expect("tab_trap");
    let tt1 = w
        .create_box(
            tab_trap,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("tt1");
    let tt2 = w
        .create_box(
            tab_trap,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("tt2");
    w.set_focus_policy(tt1, FocusPolicy::TabStop);
    w.set_focus_policy(tt2, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.set_focus_policy(box_c, FocusPolicy::TabStop);
    w.focus_node(box_c, false);
    w.interaction_mut().focus.push_trap(tab_trap);
    w.focus_node(tt1, true);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::SHIFT,
    });
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::SHIFT,
    });
    let _ = w.set_inherited_patch(
        box_c,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    );
    let _ = w.set_inherited_patch(
        tt1,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    );
    let _ = w.set_inherited_patch(
        tt2,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    );
    w.flush_layout(&mut shaper);
    w.pop_focus_trap_for(tab_trap);
    w.remove_node(tab_trap);

    let sc_tab_wrap = w
        .create_box(
            root,
            LayoutStyle::default().size(px(120.0), px(120.0)),
            VisualStyle::default(),
        )
        .expect("sc_tab_wrap");
    let sc_tab_inner = w
        .create_box(
            sc_tab_wrap,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_tab_inner");
    let sc_tab_a = w
        .create_box(
            sc_tab_inner,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("sc_tab_a");
    let sc_tab_b = w
        .create_box(
            sc_tab_inner,
            LayoutStyle::default()
                .size(px(20.0), px(20.0))
                .margin(crate::math::LogicalEdges {
                    top: px(160.0),
                    right: px(0.0),
                    bottom: px(0.0),
                    left: px(0.0),
                }),
            VisualStyle::default(),
        )
        .expect("sc_tab_b");
    w.enable_scroll(sc_tab_inner, ScrollAxes::Both);
    w.set_focus_policy(sc_tab_a, FocusPolicy::TabStop);
    w.set_focus_policy(sc_tab_b, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.interaction_mut().focus.push_trap(sc_tab_wrap);
    w.focus_node(sc_tab_a, false);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    w.pop_focus_trap_for(sc_tab_wrap);
    w.remove_node(sc_tab_wrap);

    let ev_parent = w.mount_in_portal(
        crate::interaction::OverlayLayer::Floating,
        LayoutStyle::default()
            .absolute()
            .inset_all(px(0.0))
            .size(px(120.0), px(120.0)),
        VisualStyle::default(),
    );
    let ev_c1 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c1");
    let ev_c2 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c2");
    let ev_c3 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c3");
    let ev_c4 = w
        .create_box(
            ev_parent,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        )
        .expect("ev_c4");
    w.step_frame(0.86, 0.016, &mut shaper, &mut atlas_w, &mut sw_w)
        .ok();
    w.on_event(
        ev_c1,
        crate::interaction::EventPhase::Target,
        move |ev, win| {
            if matches!(
                ev.event,
                crate::interaction::RoutedEvent::PointerDown { .. }
            ) {
                win.on_event(ev_c1, crate::interaction::EventPhase::Target, |_, _| {
                    crate::interaction::Propagation::Continue
                });
                crate::interaction::Propagation::StopImmediate
            } else {
                crate::interaction::Propagation::Continue
            }
        },
    );
    w.on_event(ev_c1, crate::interaction::EventPhase::Target, |_, _| {
        crate::interaction::Propagation::Continue
    });
    w.on_event(
        ev_parent,
        crate::interaction::EventPhase::Capture,
        move |ev, win| {
            if ev.target == ev_c2
                && matches!(
                    ev.event,
                    crate::interaction::RoutedEvent::PointerDown { .. }
                )
            {
                win.remove_node(ev_c2);
            }
            crate::interaction::Propagation::Continue
        },
    );
    w.on_event(
        ev_c3,
        crate::interaction::EventPhase::Target,
        move |ev, win| {
            if matches!(
                ev.event,
                crate::interaction::RoutedEvent::PointerDown { .. }
            ) {
                win.remove_node(ev_c3);
            }
            crate::interaction::Propagation::Continue
        },
    );
    let g_c1 = w.node_geometry(ev_c1).expect("g_c1").world_rect.origin;
    let g_c2 = w.node_geometry(ev_c2).expect("g_c2").world_rect.origin;
    let g_c3 = w.node_geometry(ev_c3).expect("g_c3").world_rect.origin;
    let g_c4 = w.node_geometry(ev_c4).expect("g_c4").world_rect.origin;
    for pt in [g_c1, g_c2, g_c3, g_c4] {
        let p = LogicalPoint::new(px(pt.x.0 + 4.0), px(pt.y.0 + 4.0));
        let _ = w.handle_input(&InputKind::PointerMove {
            position: p,
            modifiers: Modifiers::empty(),
        });
        let _ = w.handle_input(&InputKind::PointerDown {
            position: p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
        let _ = w.handle_input(&InputKind::PointerUp {
            position: p,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
    }
    let g_c4_pt = LogicalPoint::new(px(g_c4.x.0 + 4.0), px(g_c4.y.0 + 4.0));
    let _ = w.handle_input(&InputKind::PointerMove {
        position: g_c4_pt,
        modifiers: Modifiers::empty(),
    });
    w.capture_pointer(ev_c4);
    let _ = w.handle_input(&InputKind::PointerDown {
        position: g_c4_pt,
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    w.remove_node(ev_c4);
    w.remove_node(ev_parent);
    let fresh_pos = w
        .create_box(
            root,
            LayoutStyle::default().absolute().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("fresh_pos");
    w.shift_positioned_subtree(fresh_pos, LogicalPoint::new(px(12.0), px(14.0)));
    w.shift_positioned_subtree(dead_node, LogicalPoint::new(px(12.0), px(14.0)));
    w.remove_node(fresh_pos);

    {
        let (_, tree, _) = w.interaction_tree_scroll_mut();
        let _ = (
            crate::interaction::lca(tree, dead_node, box_a),
            crate::interaction::lca(tree, box_a, dead_node),
            crate::interaction::lca(tree, box_a, txt),
            crate::interaction::lca(tree, txt, box_a),
            crate::interaction::lca(tree, ed_end, ed_ctr),
            crate::interaction::lca(tree, sc_deep, ed_end),
        );
    }
    w.blur_focus();
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    w.blur_focus();
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::SHIFT,
    });
    crate::interaction::emit_focus_diff(w, Some(dead_node), None);
    let (mid2, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: false },
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Escape,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(2.0), px(2.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let (pop_on_mod, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = w.dismiss_overlay(pop_on_mod);
    let _ = w.dismiss_overlay(mid2);
    let (pid_mod_ok, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Modal { dismissible: true },
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = w.dismiss_overlay(pid_mod_ok);
    let (pid_pop, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    w.flush_layout(&mut shaper);
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(9000.0), px(9000.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let (pid_pop2, _) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    let _ = w.handle_input(&InputKind::PointerDown {
        position: LogicalPoint::new(px(2.0), px(2.0)),
        button: PointerButton::Primary,
        modifiers: Modifiers::empty(),
    });
    let _ = w.dismiss_overlay(pid_pop);
    let _ = w.dismiss_overlay(pid_pop2);
    let _ = w.dismiss_overlay(crate::interaction::PopupId(9999));
    let _ = w.close_overlay_immediately(crate::interaction::PopupId(9999));
    let _ = mroot;

    let (pid, p_root) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        Some(PopupPlacement {
            anchor: crate::math::LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Left,
            align: PopupAlign::End,
            offset: 4.0,
            margin: 4.0,
        }),
        false,
        LayoutStyle::default().size(px(40.0), px(40.0)),
        VisualStyle::default(),
        None,
    );
    w.apply_popups();
    w.set_overlay_placement(crate::interaction::PopupId(9999), None, None);
    w.set_overlay_placement(
        pid,
        Some(box_a),
        Some(PopupPlacement {
            anchor: crate::math::LogicalRect::new(px(12.0), px(12.0), px(20.0), px(20.0)),
            side: PopupSide::Right,
            align: PopupAlign::Start,
            offset: 4.0,
            margin: 4.0,
        }),
    );
    w.apply_popups();
    w.restore_scroll_offset(sc_node, LogicalPoint::new(px(5.0), px(5.0)));
    let _ = w.text_byte_index_at(txt, LogicalPoint::new(px(4.0), px(4.0)), &mut shaper);
    let _ = w.text_byte_index_at(box_a, LogicalPoint::ZERO, &mut shaper);
    let _ = p_root;
    let _ = w.close_overlay_immediately(pid);
    w.set_tooltip(box_a, Some("hide_tip".into()));
    crate::tooltip::mount_tooltip_nodes(
        w,
        box_a,
        crate::tooltip::TooltipContent::plain("ht"),
        false,
    );
    let _ = w.set_layout_style(box_a, LayoutStyle::default().display_none());
    w.flush_layout(&mut shaper);
    let _ = w.set_layout_style(box_a, LayoutStyle::default().size(px(120.0), px(80.0)));
    let (pid_no_geom, _) = w.open_floating_overlay(
        Some(box_a),
        None,
        PopupKind::Popover,
        Some(PopupPlacement {
            anchor: crate::math::LogicalRect::new(px(10.0), px(10.0), px(20.0), px(20.0)),
            side: PopupSide::Top,
            align: PopupAlign::Center,
            offset: 4.0,
            margin: 100.0,
        }),
        false,
        LayoutStyle::default().size(px(20.0), px(20.0)),
        VisualStyle::default(),
        None,
    );
    w.apply_popups();
    let _ = w.close_overlay_immediately(pid_no_geom);
    let (pid2, p_root2) = w.open_floating_overlay(
        Some(box_a),
        Some(box_a),
        PopupKind::Popover,
        None,
        true,
        LayoutStyle::default().size(px(30.0), px(30.0)),
        VisualStyle::default(),
        None,
    );
    let p_child = w
        .create_box(
            p_root2,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("p_child");
    w.set_focus_policy(p_child, FocusPolicy::TabStop);
    w.flush_layout(&mut shaper);
    w.focus_node(box_a, false);
    w.interaction_mut().focus.push_trap(p_root2);
    w.focus_node(p_child, true);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    w.remove_node(p_root2);
    let _ = w.close_overlay_immediately(pid2);

    let empty_trap = w
        .create_box(
            root,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        )
        .expect("empty_trap");
    w.flush_layout(&mut shaper);
    w.focus_node(box_c, false);
    w.interaction_mut().focus.push_trap(empty_trap);
    let _ = w.handle_input(&InputKind::Key {
        code: KeyCode::Tab,
        state: KeyState::Down,
        repeat: false,
        text: None,
        modifiers: Modifiers::empty(),
    });
    let _ = w.set_inherited_patch(
        box_c,
        InheritedPatch {
            enabled: InheritValue::Value(false),
            ..Default::default()
        },
    );
    w.pop_focus_trap_for(empty_trap);
    w.remove_node(empty_trap);
    w.resize(w.viewport(), w.scale());
    let dead_anim_h = w.animate_scalar(
        None,
        PropertyKind::Opacity,
        1.0,
        1.0,
        crate::animation::TransitionCurve::Timed {
            duration_s: 0.0,
            easing: crate::animation::Easing::Linear,
            repeat: crate::animation::RepeatMode::Once,
        },
        0.0,
    );
    w.schedule_exit_removal(dead_node, dead_anim_h);
    let exit_b = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(10.0), px(10.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("exit_b");
    let anim_h = w.animate_scalar(
        Some(exit_b),
        PropertyKind::Opacity,
        1.0,
        0.0,
        crate::animation::TransitionCurve::Timed {
            duration_s: 0.2,
            easing: crate::animation::Easing::Linear,
            repeat: crate::animation::RepeatMode::Once,
        },
        0.0,
    );
    let _ = w.has_active_animations();
    w.schedule_exit_removal(exit_b, anim_h);
    let rm_red = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(10.0), px(10.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("rm_red");
    w.set_reduce_motion(true);
    w.schedule_exit_removal(rm_red, dead_anim_h);
    w.set_reduce_motion(false);
    let _ = w.step_frame(1.5, 0.016, &mut shaper, &mut atlas_w, &mut sw_w);
    let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 1.0);
    let _ = w.step_frame(1.6, 0.016, &mut shaper, &mut atlas_w, &mut sw_w);
    let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 4.0);
    let _ = w.step_frame(1.7, 0.016, &mut shaper, &mut atlas_w, &mut MockSkipRenderer);
    let _ = w.step_frame(
        1.75,
        0.016,
        &mut shaper,
        &mut atlas_w,
        &mut MockSkipRenderer,
    );
    let _ = w.set_motion_scalar(box_b, PropertyKind::TranslateX, 6.0);
    let _ = w.step_frame(1.8, 0.016, &mut shaper, &mut atlas_w, &mut err_r);

    let sc_step = w
        .create_box(
            root,
            LayoutStyle::default()
                .size(px(80.0), px(40.0))
                .overflow_scroll(),
            VisualStyle::default(),
        )
        .expect("sc_step");
    let sc_step_child = w
        .create_box(
            sc_step,
            LayoutStyle::default().size(px(200.0), px(200.0)),
            VisualStyle::default(),
        )
        .expect("sc_step_child");
    let txt_step = w
        .create_text(
            root,
            UiContext::alloc_text_id(),
            LayoutStyle::default(),
            VisualStyle::default(),
            TextContent {
                text: "st".into(),
                spans: Vec::new(),
                style_override: None,
                version: 1,
            },
        )
        .expect("txt_step");
    w.enable_scroll(sc_step, ScrollAxes::Both);
    w.on_scroll_change(sc_step, move |_, win| {
        let _ = win.set_text(txt_step, "step_obs");
    });
    let _ = w.step_frame(1.9, 0.016, &mut shaper, &mut atlas_w, &mut sw_w);
    let _ = sc_step_child;

    let big_sub = w
        .create_node(
            root,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(40.0), px(40.0))),
            std::sync::Arc::new(VisualStyle::default()),
        )
        .expect("big_sub");
    for _ in 0..18 {
        let _ = w.create_node(
            big_sub,
            NodeKind::Box,
            std::rc::Rc::new(LayoutStyle::default().size(px(4.0), px(4.0))),
            std::sync::Arc::new(VisualStyle::default()),
        );
    }
    w.set_tooltip(big_sub, Some("big_tip".into()));
    let _ = w.open_floating_overlay(
        Some(big_sub),
        None,
        PopupKind::Popover,
        None,
        false,
        LayoutStyle::default().size(px(10.0), px(10.0)),
        VisualStyle::default(),
        None,
    );
    w.bind_scope(big_sub, crate::reactive::ScopeId::new(2, 1));
    w.remove_node(dead_node);
    w.remove_node(big_sub);
    let pr = w.portal_root();
    w.remove_node(pr);
    let _ = (sc_h_child, w.clear_editor(txt, false));

    let _ = app.flush_window_layout(wid);
    let _ = app.flush_window_layout(bad_wid);
    let _ = app.window_and_reactive_mut(bad_wid);
    {
        let (win_r, rt) = app.window_and_reactive_mut(wid).expect("w_rt");
        let eff_node = win_r
            .create_box(
                win_r.root(),
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default(),
            )
            .expect("eff_node");
        let eff_sc = rt.create_scope(None);
        win_r.bind_scope(eff_node, eff_sc);
        let eff_sig = rt.create_signal(0u32);
        let _ = rt.create_effect(win_r, None, move |rt, win| {
            if rt.read(eff_sig).copied().unwrap_or(0) > 0 {
                win.remove_node(eff_node);
            }
        });
        rt.write(eff_sig, 1);
    }
    let _ = app.flush_reactive(wid);
    let _ = app.flush_reactive(wid);
    assert_eq!(app.flush_reactive(bad_wid), 0);
    assert!(app.window_and_reactive_mut(bad_wid).is_none());
    let _ = app.resources();
    let _ = app.resources_mut();
    assert_eq!(
        crate::app::clamp_damage(None, [100, 100]),
        crate::app::DamageState::Empty
    );
    assert_eq!(
        crate::app::clamp_damage(Some([9999.0, 9999.0, 10.0, 10.0]), [100, 100]),
        crate::app::DamageState::Empty
    );
    assert_eq!(
        crate::app::quantize_damage_px(crate::app::DamageState::Empty, [100, 100]),
        crate::render::types::RenderDamage::Empty
    );
    assert_eq!(
        crate::app::quantize_damage_px(
            crate::app::DamageState::Partial([0.0, 0.0, 100.0, 100.0]),
            [100, 100]
        ),
        crate::render::types::RenderDamage::Full
    );
    assert_eq!(
        crate::app::quantize_damage_px(
            crate::app::DamageState::Partial([10.0, 10.0, 20.0, 20.0]),
            [100, 100]
        ),
        crate::render::types::RenderDamage::Partial([10, 10, 20, 20])
    );

    {
        use crate::interaction::{EventPhase, Propagation, RoutedEvent};

        let mut ov_app = App::new();
        let ov_wid = ov_app.create_window(
            "ov",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        );
        let ov_w = ov_app.window_mut(ov_wid).expect("ov_w");
        let bg_btn = ov_w
            .create_box(
                ov_w.root(),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(40.0), px(30.0)),
                VisualStyle::default(),
            )
            .expect("bg_btn");
        ov_w.set_a11y(bg_btn, accesskit::Role::Button, "bg", None);
        let (_, scrim, modal_panel) = ov_w.open_modal_overlay(
            true,
            Color::TRANSPARENT,
            LayoutStyle::default().size(px(240.0), px(180.0)),
            VisualStyle::default(),
            None,
        );
        let modal_btn = ov_w
            .create_box(
                modal_panel,
                LayoutStyle::default().size(px(80.0), px(30.0)),
                VisualStyle::default(),
            )
            .expect("modal_btn");
        let modal_clicks = Rc::new(Cell::new(0u32));
        let mc = Rc::clone(&modal_clicks);
        ov_w.on_event(modal_btn, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::Click { .. }) {
                mc.set(mc.get() + 1);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let (pop_id, pop_panel) = ov_w.open_floating_overlay(
            Some(modal_btn),
            Some(modal_btn),
            PopupKind::Popover,
            None,
            true,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(180.0), px(40.0))
                .size(px(90.0), px(70.0))
                .overflow_scroll(),
            VisualStyle::default(),
            None,
        );
        ov_w.enable_scroll(pop_panel, ScrollAxes::Vertical);
        let pop_item = ov_w
            .create_box(
                pop_panel,
                LayoutStyle::default()
                    .size(px(80.0), px(120.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            )
            .expect("pop_item");
        ov_w.set_focus_policy(pop_item, FocusPolicy::TabStop);
        ov_w.set_a11y(pop_item, accesskit::Role::Button, "pop_item", None);
        let pop_keys = Rc::new(Cell::new(0u32));
        let pk = Rc::clone(&pop_keys);
        ov_w.on_event(pop_item, EventPhase::Target, move |ev, _| {
            if matches!(ev.event, RoutedEvent::KeyDown { .. }) {
                pk.set(pk.get() + 1);
                return Propagation::Stop;
            }
            Propagation::Continue
        });
        let scrim_z = ov_w.tree().rare(scrim).map_or(0, |r| r.z_index);
        let pop_z = ov_w.tree().rare(pop_panel).map_or(0, |r| r.z_index);
        assert!(pop_z > scrim_z);

        let mut ov_shaper = TextShaper::new();
        let mut ov_atlas = crate::text::atlas::GlyphAtlas::new(128, 1);
        let mut ov_sw =
            HeadlessRenderer::new_headless(400, 300, BackendMode::Software).expect("ov_sw");
        let _ = ov_w.step_frame(0.1, 0.016, &mut ov_shaper, &mut ov_atlas, &mut ov_sw);
        assert!(ov_w.handle_a11y_action(ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: to_a11y_id(pop_item),
            action: Action::Focus,
            data: None,
        }));

        let pop_pt = ov_w.node_screen_rect(pop_item).origin;
        let mv_pop = ov_w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(pop_pt.x.0 + 10.0), px(pop_pt.y.0 + 10.0)),
            modifiers: Modifiers::empty(),
        });
        assert_eq!(mv_pop.target, Some(pop_item));
        let mv_bg = ov_w.handle_input(&InputKind::PointerMove {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            modifiers: Modifiers::empty(),
        });
        assert_eq!(mv_bg.target, None);

        let sc_pop = ov_w.handle_input(&InputKind::Scroll {
            position: LogicalPoint::new(px(pop_pt.x.0 + 10.0), px(pop_pt.y.0 + 10.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(20.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        });
        assert!(sc_pop.scroll_changed);
        let sc_bg = ov_w.handle_input(&InputKind::Scroll {
            position: LogicalPoint::new(px(20.0), px(20.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(20.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        });
        assert!(sc_bg.handled && !sc_bg.scroll_changed);

        let key_pop = ov_w.handle_input(&InputKind::Key {
            code: KeyCode::ArrowDown,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        });
        assert_eq!(key_pop.target, Some(pop_item));
        assert_eq!(pop_keys.get(), 1);
        assert!(!ov_w.handle_a11y_action(ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: to_a11y_id(bg_btn),
            action: Action::Click,
            data: None,
        }));

        let modal_btn_pt = ov_w.node_screen_rect(modal_btn).center();
        let down_modal = ov_w.handle_input(&InputKind::PointerDown {
            position: modal_btn_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
        let _ = ov_w.handle_input(&InputKind::PointerUp {
            position: modal_btn_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
        assert!(down_modal.handled);
        assert_eq!(modal_clicks.get(), 0);
        assert!(!ov_w.dismiss_overlay(pop_id));

        let _ = ov_w.handle_input(&InputKind::PointerDown {
            position: modal_btn_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
        let _ = ov_w.handle_input(&InputKind::PointerUp {
            position: modal_btn_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        });
        assert_eq!(modal_clicks.get(), 1);

        let ed_txt = ov_w
            .create_text(
                modal_panel,
                UiContext::alloc_text_id(),
                LayoutStyle::default().size(px(100.0), px(28.0)),
                VisualStyle::default(),
                TextContent {
                    text: "".into(),
                    spans: Vec::new(),
                    style_override: None,
                    version: 1,
                },
            )
            .expect("ed_txt");
        ov_w.insert_editor(ed_txt, crate::text::edit::TextEditor::new());
        ov_w.set_focus_policy(ed_txt, FocusPolicy::TabStop);
        let _ = ov_w.focus_node(ed_txt, true);
        let order = Rc::new(std::cell::RefCell::new(Vec::<(&'static str, String)>::new()));
        let ord_chg = Rc::clone(&order);
        ov_w.on_editor_change(ed_txt, move |val| {
            ord_chg.borrow_mut().push(("change", val.to_owned()));
        });
        let ord_key = Rc::clone(&order);
        ov_w.on_event(ed_txt, EventPhase::Target, move |ev, win| {
            if matches!(ev.event, RoutedEvent::KeyDown { .. }) {
                let txt = win.editor_text(ed_txt).unwrap_or_default();
                ord_key.borrow_mut().push(("keydown", txt));
            }
            Propagation::Continue
        });
        let _ = ov_w.handle_input(&InputKind::Key {
            code: KeyCode::KeyX,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: Some("x".into()),
        });
        let _ = ov_w.handle_input(&InputKind::Key {
            code: KeyCode::KeyX,
            state: KeyState::Up,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        });
        assert_eq!(
            *order.borrow(),
            vec![("change", "x".to_owned()), ("keydown", "x".to_owned())]
        );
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

#[cfg(target_os = "windows")]
static MEMORY_WIN32_CLIPBOARD: parking_lot::Mutex<String> = parking_lot::Mutex::new(String::new());

#[cfg(target_os = "windows")]
struct MemoryWin32ClipboardApi;

#[cfg(target_os = "windows")]
impl crate::platform::windows::clipboard::ClipboardApi for MemoryWin32ClipboardApi {
    fn open(&self, _: windows::Win32::Foundation::HWND) -> bool {
        true
    }
    fn close(&self) {}
    fn empty(&self) -> Result<(), crate::error::PlatformError> {
        MEMORY_WIN32_CLIPBOARD.lock().clear();
        Ok(())
    }
    fn get_unicode_text(&self) -> Result<String, crate::error::PlatformError> {
        Ok(MEMORY_WIN32_CLIPBOARD.lock().clone())
    }
    fn set_unicode_text(&self, wide: &[u16]) -> Result<(), crate::error::PlatformError> {
        let len = wide.iter().take_while(|&&c| c != 0).count();
        *MEMORY_WIN32_CLIPBOARD.lock() = String::from_utf16_lossy(&wide[..len]);
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn memory_win32_clipboard_api() -> &'static dyn crate::platform::windows::clipboard::ClipboardApi {
    &MemoryWin32ClipboardApi
}

#[cfg(target_os = "macos")]
static MEMORY_MACOS_PASTEBOARD: parking_lot::Mutex<Option<String>> = parking_lot::Mutex::new(None);

#[cfg(target_os = "macos")]
struct MemoryMacOsPasteboardOps;

#[cfg(target_os = "macos")]
impl crate::platform::macos::clipboard::PasteboardOps for MemoryMacOsPasteboardOps {
    fn read_string(&self) -> Option<String> {
        MEMORY_MACOS_PASTEBOARD.lock().clone()
    }
    fn write_string(&self, text: &str) -> bool {
        *MEMORY_MACOS_PASTEBOARD.lock() = Some(text.to_owned());
        true
    }
}

#[cfg(target_os = "macos")]
fn memory_macos_pasteboard_ops() -> &'static dyn crate::platform::macos::clipboard::PasteboardOps {
    &MemoryMacOsPasteboardOps
}

#[doc(hidden)]
pub struct HostIsolationGuard {
    prev_spawn: fn(&str, &[&str]),
    #[cfg(target_os = "windows")]
    prev_clipboard: fn() -> &'static dyn crate::platform::windows::clipboard::ClipboardApi,
    #[cfg(target_os = "windows")]
    prev_show_window: fn(
        windows::Win32::Foundation::HWND,
        windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD,
    ),
    #[cfg(target_os = "windows")]
    prev_create_config: crate::platform::windows::window::Win32CreateConfigFn,
    #[cfg(target_os = "windows")]
    prev_post_create: crate::platform::windows::window::Win32PostCreateFn,
    #[cfg(target_os = "windows")]
    prev_reveal_window: fn(windows::Win32::Foundation::HWND),
    #[cfg(target_os = "windows")]
    prev_first_reveal_flush: fn(),
    #[cfg(target_os = "macos")]
    prev_pasteboard: fn() -> &'static dyn crate::platform::macos::clipboard::PasteboardOps,
    #[cfg(target_os = "macos")]
    prev_activation_policy: fn() -> objc2_app_kit::NSApplicationActivationPolicy,
    #[cfg(target_os = "macos")]
    prev_window_origin: fn() -> objc2_foundation::NSPoint,
    #[cfg(target_os = "macos")]
    prev_post_create: fn(&objc2_app_kit::NSWindow),
    #[cfg(target_os = "macos")]
    prev_reveal_window: fn(&objc2_app_kit::NSWindow),
    lock_guard: Option<parking_lot::MutexGuard<'static, ()>>,
}

impl HostIsolationGuard {
    pub fn enter() -> Self {
        let lock_guard = HOST_ISOLATION_LOCK.lock();
        CAPTURED_SPAWNS.lock().clear();
        let prev_spawn = crate::platform::host::replace_spawn_detached(record_spawn_detached);
        #[cfg(target_os = "windows")]
        let (
            prev_clipboard,
            prev_show_window,
            prev_create_config,
            prev_post_create,
            prev_reveal_window,
            prev_first_reveal_flush,
        ) = {
            MEMORY_WIN32_CLIPBOARD.lock().clear();
            (
                crate::platform::windows::clipboard::replace_clipboard_api(
                    memory_win32_clipboard_api,
                ),
                crate::platform::windows::window::replace_show_window(
                    crate::platform::windows::window::stealth_show_window,
                ),
                crate::platform::windows::window::replace_create_config(
                    crate::platform::windows::window::stealth_create_config,
                ),
                crate::platform::windows::window::replace_post_create(
                    crate::platform::windows::window::stealth_post_create,
                ),
                crate::platform::windows::window::replace_reveal_window(
                    crate::platform::windows::window::noop_reveal_window,
                ),
                crate::platform::windows::chrome::replace_first_reveal_flush(
                    crate::platform::windows::chrome::noop_first_reveal_flush,
                ),
            )
        };
        #[cfg(target_os = "macos")]
        let (
            prev_pasteboard,
            prev_activation_policy,
            prev_window_origin,
            prev_post_create,
            prev_reveal_window,
        ) = {
            *MEMORY_MACOS_PASTEBOARD.lock() = None;
            (
                crate::platform::macos::clipboard::replace_pasteboard_ops(
                    memory_macos_pasteboard_ops,
                ),
                crate::platform::macos::event_loop::replace_activation_policy(
                    crate::platform::macos::event_loop::stealth_activation_policy,
                ),
                crate::platform::macos::window::replace_window_origin(
                    crate::platform::macos::window::stealth_window_origin,
                ),
                crate::platform::macos::window::replace_post_create(
                    crate::platform::macos::window::stealth_post_create,
                ),
                crate::platform::macos::window::replace_reveal_window(
                    crate::platform::macos::window::noop_reveal_window,
                ),
            )
        };
        Self {
            prev_spawn,
            #[cfg(target_os = "windows")]
            prev_clipboard,
            #[cfg(target_os = "windows")]
            prev_show_window,
            #[cfg(target_os = "windows")]
            prev_create_config,
            #[cfg(target_os = "windows")]
            prev_post_create,
            #[cfg(target_os = "windows")]
            prev_reveal_window,
            #[cfg(target_os = "windows")]
            prev_first_reveal_flush,
            #[cfg(target_os = "macos")]
            prev_pasteboard,
            #[cfg(target_os = "macos")]
            prev_activation_policy,
            #[cfg(target_os = "macos")]
            prev_window_origin,
            #[cfg(target_os = "macos")]
            prev_post_create,
            #[cfg(target_os = "macos")]
            prev_reveal_window,
            lock_guard: Some(lock_guard),
        }
    }

    pub fn take_captured_spawns(&self) -> Vec<(String, Vec<String>)> {
        std::mem::take(&mut *CAPTURED_SPAWNS.lock())
    }
}

impl Drop for HostIsolationGuard {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            let _ = crate::platform::windows::chrome::replace_first_reveal_flush(
                self.prev_first_reveal_flush,
            );
            let _ =
                crate::platform::windows::window::replace_reveal_window(self.prev_reveal_window);
            let _ = crate::platform::windows::window::replace_post_create(self.prev_post_create);
            let _ =
                crate::platform::windows::window::replace_create_config(self.prev_create_config);
            let _ = crate::platform::windows::window::replace_show_window(self.prev_show_window);
            let _ = crate::platform::windows::clipboard::replace_clipboard_api(self.prev_clipboard);
        }
        #[cfg(target_os = "macos")]
        {
            let _ = crate::platform::macos::window::replace_reveal_window(self.prev_reveal_window);
            let _ = crate::platform::macos::window::replace_post_create(self.prev_post_create);
            let _ = crate::platform::macos::window::replace_window_origin(self.prev_window_origin);
            let _ = crate::platform::macos::event_loop::replace_activation_policy(
                self.prev_activation_policy,
            );
            let _ = crate::platform::macos::clipboard::replace_pasteboard_ops(self.prev_pasteboard);
        }
        let _ = crate::platform::host::replace_spawn_detached(self.prev_spawn);
        drop(self.lock_guard.take());
    }
}

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn verify_macos_isolation_defaults(window: &objc2_app_kit::NSWindow) {
    crate::platform::macos::window::noop_post_create(window);
    crate::platform::macos::window::noop_reveal_window(window);
    let _ = crate::platform::macos::window::default_window_origin();
    let _ = crate::platform::macos::event_loop::default_activation_policy();
}

#[doc(hidden)]
pub fn verify_platform_and_runtime() {
    use std::time::Duration;

    use crate::{
        platform::{
            host::{
                is_allowed_external_url, open_external_url, open_external_url_cmd,
                real_spawn_detached,
            },
            scroll::{
                WIN32_WHEEL_PAGESCROLL, normalize_macos_wheel, normalize_wayland_axis,
                normalize_win32_wheel,
            },
            types::{ChromeLayout, PlatformHost},
        },
        render::types::{RenderDamage, RendererBackend},
        runtime::{
            desktop::DesktopApp,
            types::{ChromeRegions, Dispatcher, HostCommand, WindowConfig, WindowDelegate},
        },
    };

    let isolation = HostIsolationGuard::enter();

    let _ = (
        normalize_win32_wheel(false, 0, 3, 3),
        normalize_win32_wheel(true, 120, 3, 0),
        normalize_win32_wheel(true, 120, 3, WIN32_WHEEL_PAGESCROLL),
        normalize_win32_wheel(true, 120, 3, 3),
        normalize_win32_wheel(false, 120, 0, 3),
        normalize_win32_wheel(false, 120, WIN32_WHEEL_PAGESCROLL, 3),
        normalize_win32_wheel(false, 120, 3, 3),
        normalize_macos_wheel(false, 0.0, 0.0),
        normalize_macos_wheel(true, 1.0, 2.0),
        normalize_macos_wheel(false, 1.0, 0.0),
        normalize_wayland_axis(true, 0.0),
        normalize_wayland_axis(true, 4.0),
        normalize_wayland_axis(false, 4.0),
        normalize_wayland_axis(false, f64::NAN),
    );
    assert!(!is_allowed_external_url(""));
    assert!(!is_allowed_external_url("   "));
    assert!(!is_allowed_external_url("https://example.invalid/a\nb"));
    assert!(!is_allowed_external_url("file:///etc/passwd"));
    assert!(is_allowed_external_url("http://example.invalid"));
    assert!(is_allowed_external_url("https://example.invalid"));
    let (expected_prog, expected_args) = open_external_url_cmd("https://example.invalid");
    real_spawn_detached("__kytrix_nonexistent_cmd__", &[]);
    open_external_url("");
    assert!(isolation.take_captured_spawns().is_empty());
    open_external_url("https://example.invalid");
    let captured = isolation.take_captured_spawns();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].0, expected_prog);
    assert_eq!(
        captured[0].1,
        expected_args
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    );

    let cfg = WindowConfig::default();
    let disp = Dispatcher::new();
    let b0 = disp.has_pending();
    disp.post(|| {});
    let b1 = disp.has_pending();
    let ran = disp.run_pending();
    disp.post(|| {});
    disp.attach_waker(std::sync::Arc::new(|| {}));
    let _ = disp.run_pending();
    assert!(!b0);
    assert!(b1);
    assert_eq!(ran, 1);
    assert!(!disp.has_pending());
    assert_eq!(normalize_win32_wheel(false, 0, 3, 3), None);
    assert_eq!(normalize_wayland_axis(false, f64::NAN), None);
    assert!(normalize_win32_wheel(true, 120, 3, 3).is_some());

    struct MockHost {
        disp: Dispatcher,
        step: usize,
        size: LogicalSize,
        scale: ScaleFactor,
        minimized: bool,
        close_req: bool,
        modal_steps: u8,
    }
    impl PlatformHost for MockHost {
        fn size(&self) -> LogicalSize {
            self.size
        }
        fn scale_factor(&self) -> ScaleFactor {
            self.scale
        }
        fn refresh_rate_hz(&self) -> f64 {
            60.0
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            self.minimized
        }
        fn close_requested(&self) -> bool {
            self.close_req
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn dispatcher(&self) -> Dispatcher {
            self.disp.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn crate::platform::types::Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _: &str) -> Result<(), crate::error::PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _: &str) {}
        fn set_title(&mut self, _: &str) {}
        fn set_dark_mode(&mut self, _: bool) {}
        fn set_cursor(&mut self, _: crate::style::Cursor) {}
        fn set_chrome_layout(&mut self, _: ChromeLayout) {}
        fn sync_ime_state(&mut self, _: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, _: &mut Window) {}
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            self.step += 1;
            match self.step {
                1 => vec![InputKind::WindowScaleChanged {
                    scale: ScaleFactor::new(1.5),
                }],
                2 => vec![
                    InputKind::WindowResized {
                        size: LogicalSize::new(px(320.0), px(240.0)),
                        scale: ScaleFactor::ONE,
                    },
                    InputKind::WindowScaleChanged {
                        scale: ScaleFactor::new(1.25),
                    },
                ],
                3 => {
                    self.minimized = true;
                    Vec::new()
                }
                4 => {
                    self.minimized = false;
                    Vec::new()
                }
                _ => {
                    self.close_req = true;
                    vec![InputKind::CloseRequested]
                }
            }
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            if self.step == 1 {
                vec![ActionRequest {
                    action: accesskit::Action::Focus,
                    target_tree: accesskit::TreeId::ROOT,
                    target_node: accesskit::NodeId(0),
                    data: None,
                }]
            } else {
                Vec::new()
            }
        }
        fn pump(&mut self) -> bool {
            true
        }
        fn pump_with_modal_step(
            &mut self,
            on_modal_step: &mut dyn FnMut(
                &mut dyn PlatformHost,
            ) -> Result<(), crate::error::EngineError>,
        ) -> Result<bool, crate::error::EngineError> {
            if self.modal_steps > 0 {
                self.modal_steps -= 1;
                if self.modal_steps == 0 {
                    self.close_req = true;
                }
                on_modal_step(self)?;
            }
            Ok(self.pump())
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {}
        fn wait_for_next_frame(&mut self, _: bool, _: f64) {}
    }
    struct MockRenderer;
    impl RendererBackend for MockRenderer {
        fn backend_name(&self) -> &'static str {
            "mock"
        }
        fn completed_fence(&self) -> u64 {
            1
        }
        fn render_frame(
            &mut self,
            _: &crate::scene::DisplayList,
            _: &crate::animation::MotionTable,
            _: &mut crate::text::atlas::GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Ok(RenderStats::default())
        }
        fn render_motion_only(
            &mut self,
            dl: &crate::scene::DisplayList,
            m: &crate::animation::MotionTable,
            a: &mut crate::text::atlas::GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.render_frame(dl, m, a)
        }
        fn set_frame_damage(&mut self, _: RenderDamage) {}
        fn set_in_modal_loop(&mut self, _: bool) {}
        fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
            Ok(())
        }
        fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
            Ok(())
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::NoAdapter)
        }
    }
    struct MockDel {
        cmds: Vec<HostCommand>,
    }
    impl WindowDelegate for MockDel {
        fn mount(
            &mut self,
            _: &mut Window,
            _: &mut ReactiveRuntime,
            _: &crate::runtime::types::RuntimeContext,
        ) {
        }
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            true
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            false
        }
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            std::mem::take(&mut self.cmds)
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> crate::style::Cursor {
            crate::style::Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn shutdown(&mut self) {}
    }
    let mut host = MockHost {
        disp,
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 0,
    };
    let _ = (
        host.is_in_modal_loop(),
        host.pending_geometry(),
        host.hold_before_input_sample(1.0, false),
        host.reveal_after_first_present(),
    );
    let _ = host.take_clipboard();
    let mut r = MockRenderer;
    assert!(!r.will_reconfigure_on_resize(1, 1));
    let _ = (r.backend_name(), r.completed_fence());
    r.set_frame_damage(RenderDamage::Full);
    r.set_in_modal_loop(false);
    let _ = r.resize_surface(1, 1);
    let _ = r.trim_idle_resources();
    let _ = r.readback();
    let _ = r.render_motion_only(
        &crate::scene::DisplayList::default(),
        &crate::animation::MotionTable::default(),
        &mut crate::text::atlas::GlyphAtlas::new(64, 1),
    );
    let mut del = MockDel {
        cmds: vec![
            HostCommand::OpenUrl(SmolStr::new_static("")),
            HostCommand::CopyClipboard(SmolStr::new_static("x")),
            HostCommand::Minimize,
            HostCommand::ToggleMaximize,
            HostCommand::SetTitle(SmolStr::new_static("t")),
            HostCommand::SetDarkMode(true),
        ],
    };
    let _ = DesktopApp::run_with_host_trim(&mut host, &mut r, &cfg, &mut del, Duration::ZERO);
    struct WaitResizeHost {
        disp: Dispatcher,
        step: usize,
        pump_ok: bool,
    }
    impl PlatformHost for WaitResizeHost {
        fn size(&self) -> LogicalSize {
            LogicalSize::new(px(300.0), px(200.0))
        }
        fn scale_factor(&self) -> ScaleFactor {
            ScaleFactor::ONE
        }
        fn refresh_rate_hz(&self) -> f64 {
            60.0
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            false
        }
        fn close_requested(&self) -> bool {
            false
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn dispatcher(&self) -> Dispatcher {
            self.disp.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn crate::platform::types::Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _: &str) -> Result<(), crate::error::PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _: &str) {}
        fn set_title(&mut self, _: &str) {}
        fn set_dark_mode(&mut self, _: bool) {}
        fn set_cursor(&mut self, _: crate::style::Cursor) {}
        fn set_chrome_layout(&mut self, _: ChromeLayout) {}
        fn sync_ime_state(&mut self, _: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, _: &mut Window) {}
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            self.step += 1;
            if self.step == 1 {
                vec![
                    InputKind::WindowResized {
                        size: LogicalSize::new(px(320.0), px(240.0)),
                        scale: ScaleFactor::ONE,
                    },
                    InputKind::WindowScaleChanged {
                        scale: ScaleFactor::new(1.25),
                    },
                ]
            } else if self.step == 2 {
                vec![InputKind::PointerMove {
                    position: LogicalPoint::new(px(5.0), px(5.0)),
                    modifiers: Modifiers::empty(),
                }]
            } else if self.step == 3 {
                Vec::new()
            } else {
                self.pump_ok = false;
                Vec::new()
            }
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            Vec::new()
        }
        fn pump(&mut self) -> bool {
            self.pump_ok
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {}
        fn wait_for_next_frame(&mut self, _: bool, _: f64) {}
    }
    struct TimerDel {
        box_n: Option<NodeId>,
    }
    impl WindowDelegate for TimerDel {
        fn mount(
            &mut self,
            w: &mut Window,
            _: &mut ReactiveRuntime,
            _: &crate::runtime::types::RuntimeContext,
        ) {
            let b = w
                .create_box(
                    w.root(),
                    crate::style::LayoutStyle::default().size(px(100.0), px(100.0)),
                    crate::style::VisualStyle::default(),
                )
                .expect("b");
            w.set_tooltip(b, Some("hover".into()));
            self.box_n = Some(b);
        }
        fn handle_input(
            &mut self,
            w: &mut Window,
            _: &mut ReactiveRuntime,
            ev: &InputKind,
        ) -> bool {
            w.handle_input(ev).handled
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            false
        }
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> crate::style::Cursor {
            crate::style::Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn shutdown(&mut self) {}
    }
    let mut host2 = WaitResizeHost {
        disp: Dispatcher::new(),
        step: 0,
        pump_ok: true,
    };
    let mut del2 = TimerDel { box_n: None };
    let _ = DesktopApp::run_with_host_trim(
        &mut host2,
        &mut r,
        &cfg,
        &mut del2,
        Duration::from_millis(500),
    );
    let _ = host2.set_clipboard_text("x");
    host2.open_external_url("");
    host2.set_title("t");
    host2.minimize();
    host2.toggle_maximize();
    host2.close();

    struct MockRenderErr;
    impl RendererBackend for MockRenderErr {
        fn backend_name(&self) -> &'static str {
            "mock-render-err"
        }
        fn completed_fence(&self) -> u64 {
            0
        }
        fn render_frame(
            &mut self,
            _: &crate::scene::DisplayList,
            _: &crate::animation::MotionTable,
            _: &mut crate::text::atlas::GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Err(RenderError::NoAdapter)
        }
        fn render_motion_only(
            &mut self,
            _: &crate::scene::DisplayList,
            _: &crate::animation::MotionTable,
            _: &mut crate::text::atlas::GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            Err(RenderError::NoAdapter)
        }
        fn set_frame_damage(&mut self, _: RenderDamage) {}
        fn set_in_modal_loop(&mut self, _: bool) {}
        fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
            Ok(())
        }
        fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
            Ok(())
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::NoAdapter)
        }
    }
    let mut host_re = MockHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 0,
    };
    let mut re = MockRenderErr;
    let _ = (re.backend_name(), re.completed_fence(), re.readback());
    re.set_frame_damage(RenderDamage::Full);
    re.set_in_modal_loop(false);
    let _ = re.resize_surface(1, 1);
    let _ = re.trim_idle_resources();
    let _ = re.render_motion_only(
        &crate::scene::DisplayList::default(),
        &crate::animation::MotionTable::default(),
        &mut crate::text::atlas::GlyphAtlas::new(64, 1),
    );
    let mut del_re = MockDel { cmds: Vec::new() };
    let _ =
        DesktopApp::run_with_host_trim(&mut host_re, &mut re, &cfg, &mut del_re, Duration::ZERO);
    let mut host3 = MockHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 0,
    };
    let mut del3 = MockDel {
        cmds: vec![HostCommand::CloseWindow],
    };
    let _ = DesktopApp::run_with_host_trim(&mut host3, &mut r, &cfg, &mut del3, Duration::ZERO);
    let mut host_modal = MockHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 2,
    };
    let mut del_modal = MockDel { cmds: Vec::new() };
    let _ = DesktopApp::run_with_host_trim(
        &mut host_modal,
        &mut r,
        &cfg,
        &mut del_modal,
        Duration::ZERO,
    );
    let mut host_modal_err = MockHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 2,
    };
    let mut del_modal_err = MockDel { cmds: Vec::new() };
    let _ = DesktopApp::run_with_host_trim(
        &mut host_modal_err,
        &mut re,
        &cfg,
        &mut del_modal_err,
        Duration::ZERO,
    );

    #[cfg(target_os = "windows")]
    verify_windows_platform_internals(&isolation);
    #[cfg(target_os = "macos")]
    verify_macos_platform_internals();
}

#[cfg(target_os = "macos")]
fn verify_macos_platform_internals() {
    use crate::platform::{
        macos::clipboard::{MacOsClipboard, PasteboardOps, clipboard_get_text, clipboard_set_text},
        types::Clipboard,
    };

    struct FailPasteboard;
    impl PasteboardOps for FailPasteboard {
        fn read_string(&self) -> Option<String> {
            None
        }
        fn write_string(&self, _: &str) -> bool {
            false
        }
    }
    assert!(clipboard_get_text(&FailPasteboard).is_err());
    assert!(clipboard_set_text(&FailPasteboard, "x").is_err());

    let mut cb = MacOsClipboard::new();
    assert!(cb.get_text().is_err());
    cb.set_text("isolated-macos").expect("set isolated macos");
    assert_eq!(cb.get_text().expect("get isolated macos"), "isolated-macos");
}

#[cfg(target_os = "windows")]
fn verify_windows_platform_internals(isolation: &HostIsolationGuard) {
    use std::sync::Arc;

    use accesskit::ActionHandler;
    use parking_lot::Mutex;
    use windows::{
        Win32::{
            Foundation::{E_FAIL, GlobalFree, HWND, LPARAM, POINT, RECT, WAIT_OBJECT_0, WPARAM},
            Graphics::{
                DirectComposition::DCompositionCreateDevice2,
                Gdi::{GetDC, ReleaseDC},
            },
            UI::{
                Controls::WM_MOUSELEAVE,
                Input::Ime::{ATTR_CONVERTED, ATTR_TARGET_CONVERTED, GCS_COMPSTR, GCS_RESULTSTR},
                Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABS_AUTOHIDE},
                WindowsAndMessaging::*,
            },
        },
        core::{Error as WinError, IUnknown},
    };

    use crate::{
        math::LogicalRect,
        platform::{
            types::{ChromeLayout, Clipboard, PlatformHost},
            windows::{
                a11y::QueuedActionHandler,
                chrome::{
                    apply_autohide_taskbar_inset, compute_client_nchittest_code, frame_thickness_y,
                    handle_nccalcsize, handle_nchittest, resolve_autohide_edge,
                    top_border_thickness_y,
                },
                clipboard::{
                    ClipboardApi, Win32Clipboard, alloc_and_write_unicode_text, clipboard_err,
                    clipboard_get_text, clipboard_set_text, decode_locked_utf16,
                    open_clipboard_with_retry, write_locked_utf16,
                },
                cursor::Win32CursorBank,
                dcomp::{Win32DCompPresenter, set_compositor_clock_boost},
                event_loop::{
                    CompositorWaitResult, EventHandleSlot, Win32EventLoop, clamp_timer_due_100ns,
                    classify_compositor_wait, compute_jit_sample_hold_ms, create_event,
                    create_high_res_timer, signal_wake_handle,
                },
                ime::{
                    build_ime_clauses, cancel_ime, compose_ime_events, decode_utf16_le_bytes,
                    handle_ime_composition, query_imm_comp_string, read_comp_bytes,
                    sync_ime_snapshot, utf16_unit_to_byte, with_imc,
                },
                window::{
                    WM_UI_CMD, WM_UI_SHUTDOWN, Win32Host, Win32SharedBridge, Win32Window,
                    apply_dark_mode_update, client_logical_size, decode_utf16_unit,
                    display_refresh_rate_hz, dpi_scale, map_vk_to_keycode, measure_nc_size_delta,
                    modifiers_from_key_state, pointer_btn, query_spi_u32, run_desktop_with,
                    to_wide, toggle_zoom,
                },
            },
        },
        runtime::types::{Dispatcher, WindowConfig},
        style::{Cursor, LayoutStyle, VisualStyle},
        tree::FocusPolicy,
    };
    let q = Arc::new(Mutex::new(Vec::new()));
    let mut qa = QueuedActionHandler::new(Arc::clone(&q), Dispatcher::new());
    qa.do_action(ActionRequest {
        action: accesskit::Action::Focus,
        target_tree: accesskit::TreeId::ROOT,
        target_node: accesskit::NodeId(1),
        data: None,
    });

    let _ = (frame_thickness_y(0), top_border_thickness_y(0));
    let mut r_inset = RECT {
        left: 0,
        top: 0,
        right: 100,
        bottom: 100,
    };
    for e in [
        Some(ABE_TOP),
        Some(ABE_LEFT),
        Some(ABE_RIGHT),
        Some(ABE_BOTTOM),
        None,
    ] {
        apply_autohide_taskbar_inset(&mut r_inset, e);
    }
    let _ = (
        resolve_autohide_edge(0, true, true, true, ABE_TOP),
        resolve_autohide_edge(ABS_AUTOHIDE as usize, true, true, true, ABE_TOP),
        resolve_autohide_edge(ABS_AUTOHIDE as usize, true, true, false, ABE_TOP),
    );
    let cl = ChromeLayout {
        titlebar_height: 32,
        resize_border: 8,
        maximize_button_rect: Some([80, 0, 20, 20]),
        drag_rects: vec![[0, 0, 60, 32]],
    };
    let cl_bar = ChromeLayout {
        titlebar_height: 32,
        resize_border: 8,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    };
    let cr = RECT {
        left: 0,
        top: 0,
        right: 200,
        bottom: 200,
    };
    let _ = (
        compute_client_nchittest_code(cr, POINT { x: 85, y: 5 }, false, &cl),
        compute_client_nchittest_code(cr, POINT { x: 2, y: 2 }, false, &cl),
        compute_client_nchittest_code(cr, POINT { x: 198, y: 2 }, false, &cl),
        compute_client_nchittest_code(cr, POINT { x: 50, y: 2 }, false, &cl),
        compute_client_nchittest_code(cr, POINT { x: 30, y: 16 }, false, &cl),
        compute_client_nchittest_code(cr, POINT { x: 30, y: 16 }, true, &cl_bar),
        compute_client_nchittest_code(cr, POINT { x: 30, y: 100 }, true, &cl),
    );

    let _ = clipboard_err(WinError::from(E_FAIL));
    let mut ok_wr = |_: windows::Win32::Foundation::HGLOBAL| Ok(());
    let _ = ok_wr(windows::Win32::Foundation::HGLOBAL::default());
    let _ = alloc_and_write_unicode_text(0, &[], &mut ok_wr);
    let _ = alloc_and_write_unicode_text(usize::MAX, &[65, 0], &mut ok_wr);
    let _ = alloc_and_write_unicode_text(4, &[65, 0], &mut |_| {
        Err(crate::error::PlatformError::Clipboard("fail".into()))
    });
    assert!(
        alloc_and_write_unicode_text(4, &[65, 0], &mut |hg| {
            unsafe {
                let _ = GlobalFree(Some(hg));
            }
            Ok(())
        })
        .is_ok()
    );
    let mut unlock_cb = || {};
    let mut ok_commit = || Ok(());
    let buf = [b'A' as u16, 0];
    let mut dst = [0u16; 2];
    let _ = decode_locked_utf16(std::ptr::null(), 0, &mut unlock_cb);
    let _ = decode_locked_utf16(buf.as_ptr(), 2, &mut unlock_cb);
    let _ = write_locked_utf16(std::ptr::null_mut(), &buf, &mut unlock_cb, &mut ok_commit);
    let _ = write_locked_utf16(dst.as_mut_ptr(), &buf, &mut unlock_cb, &mut ok_commit);
    struct FailClip;
    impl ClipboardApi for FailClip {
        fn open(&self, _: HWND) -> bool {
            false
        }
        fn close(&self) {}
        fn empty(&self) -> Result<(), crate::error::PlatformError> {
            Ok(())
        }
        fn get_unicode_text(&self) -> Result<String, crate::error::PlatformError> {
            Ok(String::new())
        }
        fn set_unicode_text(&self, _: &[u16]) -> Result<(), crate::error::PlatformError> {
            Ok(())
        }
    }
    struct FailEmptyClip;
    impl ClipboardApi for FailEmptyClip {
        fn open(&self, _: HWND) -> bool {
            true
        }
        fn close(&self) {}
        fn empty(&self) -> Result<(), crate::error::PlatformError> {
            Err(crate::error::PlatformError::Clipboard("empty".into()))
        }
        fn get_unicode_text(&self) -> Result<String, crate::error::PlatformError> {
            Ok(String::new())
        }
        fn set_unicode_text(&self, _: &[u16]) -> Result<(), crate::error::PlatformError> {
            Ok(())
        }
    }
    let _ = open_clipboard_with_retry(&FailClip, HWND::default());
    let _ = clipboard_get_text(&FailClip, HWND::default());
    let _ = clipboard_set_text(&FailClip, HWND::default(), "hi");
    let _ = clipboard_set_text(&FailEmptyClip, HWND::default(), "hi");
    {
        let fc = FailClip;
        fc.close();
        let _ = (fc.empty(), fc.get_unicode_text(), fc.set_unicode_text(&[]));
        let fe = FailEmptyClip;
        let _ = (fe.get_unicode_text(), fe.set_unicode_text(&[]));
    }
    let mut mem_cb = Win32Clipboard::new(HWND::default());
    mem_cb.set_text("isolated-win32").expect("set isolated");
    assert_eq!(mem_cb.get_text().expect("get isolated"), "isolated-win32");

    let mut bank = Win32CursorBank::default();
    bank.apply(Cursor::Default, ScaleFactor::ONE);
    bank.apply(Cursor::Default, ScaleFactor::ONE);
    bank.apply(Cursor::Pointer, ScaleFactor::ONE);
    bank.apply(Cursor::Grab, ScaleFactor::new(1.5));

    set_compositor_clock_boost(false);

    let _ = (
        classify_compositor_wait(WAIT_OBJECT_0.0),
        classify_compositor_wait(WAIT_OBJECT_0.0 + 1),
        classify_compositor_wait(0x102),
        classify_compositor_wait(u32::MAX),
        clamp_timer_due_100ns(f64::NAN),
        clamp_timer_due_100ns(2.0),
        compute_jit_sample_hold_ms(60.0, 1.0, 0.0, true, false),
        compute_jit_sample_hold_ms(60.0, 50.0, 0.0, false, false),
        compute_jit_sample_hold_ms(60.0, 1.0, 0.0, false, false),
    );
    signal_wake_handle(0);
    let slot = EventHandleSlot::empty();
    slot.signal();
    slot.reset();
    slot.invalidate_and_close();
    for fail_at in 0..3usize {
        let mut ev_calls = 0usize;
        let _ = Win32EventLoop::new_with(
            Dispatcher::new(),
            &mut || {
                if fail_at == 0 {
                    Err(WinError::from(E_FAIL))
                } else {
                    create_high_res_timer()
                }
            },
            &mut |manual| {
                ev_calls += 1;
                if ev_calls == fail_at {
                    Err(WinError::from(E_FAIL))
                } else {
                    create_event(manual)
                }
            },
        );
    }
    let el = Win32EventLoop::new(Dispatcher::new()).expect("el");
    signal_wake_handle(el.wake_event_raw());
    el.wait_for_events(None);
    el.wait_for_events(Some(1.0));
    el.wait_for_next_frame_with(true, 1.0, &mut |_| CompositorWaitResult::Unavailable);
    el.wait_for_next_frame_with(false, 1.0, &mut |_| CompositorWaitResult::Timeout);
    el.hold_high_res_ms(0.0);
    el.hold_high_res_ms(1.0);

    let _ = with_imc(HWND::default(), |_| ());
    cancel_ime(HWND::default());
    let _ = read_comp_bytes(&mut |_| 0);
    let _ = read_comp_bytes(&mut |b| match b {
        None => 2,
        Some(sl) => {
            sl.copy_from_slice(&[0x41, 0x00]);
            2
        }
    });
    let _ = decode_utf16_le_bytes(&[]);
    let _ = decode_utf16_le_bytes(&[0x41, 0x00]);
    let _ = build_ime_clauses(
        "aabb",
        &[
            ATTR_TARGET_CONVERTED as u8,
            ATTR_TARGET_CONVERTED as u8,
            ATTR_CONVERTED as u8,
            0,
        ],
    );
    let _ = utf16_unit_to_byte("三沙😀ab", 3);
    let _ = utf16_unit_to_byte("ab", 5);
    let mut ime_out = Vec::new();
    compose_ime_events(0, None, None, 0, &[], &mut ime_out);
    compose_ime_events(
        GCS_RESULTSTR.0 | GCS_COMPSTR.0,
        Some("ok".into()),
        Some("xy".into()),
        1,
        &[ATTR_TARGET_CONVERTED as u8, 0],
        &mut ime_out,
    );

    let bridge = Win32SharedBridge::new(
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    );
    bridge.post_command(
        HWND::default(),
        crate::platform::windows::window::HwndCommand::SetDarkMode(true),
    );
    let mut dark_flag = false;
    apply_dark_mode_update(&bridge, &mut dark_flag, true);
    apply_dark_mode_update(&bridge, &mut dark_flag, false);
    bridge.enter_modal_loop();
    bridge.exit_modal_loop();
    bridge.exit_modal_loop();
    bridge.extend_inputs(Vec::new());
    bridge.extend_inputs(vec![InputKind::PointerLeave]);
    bridge.push_input(InputKind::PointerMove {
        position: LogicalPoint::ZERO,
        modifiers: Modifiers::empty(),
    });
    bridge.push_input(InputKind::PointerMove {
        position: LogicalPoint::new(px(5.0), px(5.0)),
        modifiers: Modifiers::empty(),
    });
    for d in [
        ScrollDelta::Pixels(LogicalPoint::new(px(1.0), px(2.0))),
        ScrollDelta::Pixels(LogicalPoint::new(px(3.0), px(4.0))),
        ScrollDelta::Lines { x: 1.0, y: 1.0 },
        ScrollDelta::Lines { x: 2.0, y: 2.0 },
        ScrollDelta::Pages { x: 1.0, y: 1.0 },
        ScrollDelta::Pages { x: 1.0, y: 1.0 },
        ScrollDelta::Pixels(LogicalPoint::ZERO),
    ] {
        bridge.push_input(InputKind::Scroll {
            position: LogicalPoint::ZERO,
            delta: d,
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        });
    }

    let _ = (
        modifiers_from_key_state(&mut |_| true),
        pointer_btn(WM_LBUTTONDOWN, WPARAM(0)),
        pointer_btn(WM_RBUTTONDOWN, WPARAM(0)),
        pointer_btn(WM_MBUTTONDOWN, WPARAM(0)),
        pointer_btn(WM_XBUTTONDOWN, WPARAM(1 << 16)),
        pointer_btn(WM_XBUTTONDOWN, WPARAM(2 << 16)),
        pointer_btn(WM_XBUTTONDOWN, WPARAM(3 << 16)),
        decode_utf16_unit(&mut None, 0xD83D),
        decode_utf16_unit(&mut Some(0xD83D), 0xDE00),
        decode_utf16_unit(&mut None, b'A' as u16),
    );
    for vk in [0x41u16, 0x30, 0x70, 0x0D, 0xFF] {
        let _ = map_vk_to_keycode(vk);
    }

    let missing_cls = to_wide("__kytrix_missing_class__");
    let _ = Win32Window::create_with_class_and_bridge(
        &WindowConfig::default(),
        Dispatcher::new(),
        Arc::new(bridge),
        false,
        false,
        Default::default(),
        &missing_cls,
    );

    let _ = (
        measure_nc_size_delta(HWND::default()),
        client_logical_size(HWND::default(), LogicalSize::new(px(10.0), px(10.0))),
        display_refresh_rate_hz(windows::core::PCWSTR::null(), 9999),
        query_spi_u32(SYSTEM_PARAMETERS_INFO_ACTION(0xFFFF), 42),
        dpi_scale(HWND::default()),
    );
    struct NoopDel {
        ticks: u8,
    }
    impl crate::runtime::types::WindowDelegate for NoopDel {
        fn mount(
            &mut self,
            _: &mut Window,
            _: &mut ReactiveRuntime,
            _: &crate::runtime::types::RuntimeContext,
        ) {
        }
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            false
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks = self.ticks.saturating_add(1);
            self.ticks < 2
        }
        fn drain_host_commands(&mut self) -> Vec<crate::runtime::types::HostCommand> {
            if self.ticks >= 2 {
                vec![crate::runtime::types::HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn chrome_regions(&self, _: &Window) -> crate::runtime::types::ChromeRegions {
            Default::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn shutdown(&mut self) {}
    }
    use crate::runtime::types::WindowDelegate;
    let mut nd = NoopDel { ticks: 0 };
    let mut tmp_rt = ReactiveRuntime::new();
    let mut tmp_w = Window::new(
        WindowId::new(9, 1),
        "tmp",
        LogicalSize::new(px(10.0), px(10.0)),
        ScaleFactor::ONE,
    );
    let _ = nd.handle_input(&mut tmp_w, &mut tmp_rt, &InputKind::PointerLeave);
    let mut err_host = |_: &WindowConfig| Err(crate::error::PlatformError::Init("h".into()));
    let mut err_ren = |_: HWND, _: LogicalSize, _: ScaleFactor| Err(RenderError::NoAdapter);
    let _ = run_desktop_with(
        WindowConfig::default(),
        &mut nd,
        &mut err_host,
        &mut err_ren,
    );
    let _ = run_desktop_with(
        WindowConfig::default(),
        &mut nd,
        &mut |c| Win32Host::create(c, false),
        &mut err_ren,
    );
    let mut nd_ok = NoopDel { ticks: 0 };
    let _ = run_desktop_with(
        WindowConfig::default(),
        &mut nd_ok,
        &mut |c| Win32Host::create(c, false),
        &mut |_, _, _| {
            crate::render::d3d12::renderer::D3d12Renderer::new_headless(100, 100, BackendMode::Auto)
        },
    );

    let cfg = WindowConfig {
        borderless_chrome: true,
        min_size: Some(LogicalSize::new(px(100.0), px(80.0))),
        max_size: Some(LogicalSize::new(px(1920.0), px(1080.0))),
        ..Default::default()
    };
    let mut err_el = |_: Dispatcher| Err(crate::error::PlatformError::Init("el".into()));
    let err_wc = |_: &WindowConfig, _: Dispatcher, _: Arc<Win32SharedBridge>, _: bool| {
        Err(crate::error::PlatformError::WindowCreate("fail".into()))
    };
    let _ = Win32Host::create_with(&cfg, false, &mut err_el, err_wc);
    let _ = Win32Host::create_with(&cfg, false, &mut Win32EventLoop::new, err_wc);
    let cur_bridge = Arc::new(Win32SharedBridge::new(
        cfg.size,
        ScaleFactor::ONE,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    ));
    cur_bridge.post_command(
        HWND(0x1234usize as _),
        crate::platform::windows::window::HwndCommand::SetDarkMode(true),
    );
    let drop_plain =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), false)
            .expect("drop_plain");
    drop(drop_plain);
    let drop_win =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), false)
            .expect("drop_win");
    unsafe {
        let _ = crate::platform::windows::window::window_proc(
            drop_win.hwnd(),
            WM_ENTERSIZEMOVE,
            WPARAM(0),
            LPARAM(0),
        );
    }
    drop(drop_win);
    let hinst_nq =
        unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None).expect("hinst_nq") };
    let nq_win = Win32Window::create_with_class_and_bridge(
        &cfg,
        Dispatcher::new(),
        Arc::clone(&cur_bridge),
        false,
        false,
        hinst_nq,
        &to_wide("KytrixWindowClass"),
    )
    .expect("nq_win");
    unsafe {
        let _ = DestroyWindow(nq_win.hwnd());
    }
    drop(nq_win);
    let quit_win =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), true)
            .expect("quit_win");
    let quit_hwnd = quit_win.hwnd();
    unsafe {
        let _ = DestroyWindow(quit_hwnd);
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_QUIT, WM_QUIT, PM_REMOVE);
    }
    drop(quit_win);

    let cur_win =
        Win32Window::create_for_host(&cfg, Dispatcher::new(), Arc::clone(&cur_bridge), false)
            .expect("cur_win");
    let cur_hwnd = cur_win.hwnd();
    let mut dummy_ime = [0u8; 4];
    let _ = query_imm_comp_string(
        windows::Win32::UI::Input::Ime::HIMC::default(),
        GCS_COMPSTR,
        Some(&mut dummy_ime),
    );
    cur_bridge.push_input(InputKind::WindowScaleChanged {
        scale: ScaleFactor::new(1.5),
    });
    let _ = with_imc(cur_hwnd, |himc| {
        let _ = query_imm_comp_string(himc, GCS_COMPSTR, None);
    });
    let (mut cur_ime_act, mut cur_ime_ed) = (false, None);
    let cur_snap = EditorImeSnapshot {
        editor_id: 9,
        text: "abc".into(),
        caret_rect: crate::math::LogicalRect::new(px(2.0), px(3.0), px(1.5), px(14.0)),
    };
    sync_ime_snapshot(
        cur_hwnd,
        &mut cur_ime_act,
        &mut cur_ime_ed,
        Some(&cur_snap),
        1.0,
    );
    sync_ime_snapshot(
        cur_hwnd,
        &mut cur_ime_act,
        &mut cur_ime_ed,
        Some(&cur_snap),
        1.0,
    );
    sync_ime_snapshot(cur_hwnd, &mut cur_ime_act, &mut cur_ime_ed, None, 1.0);
    unsafe {
        use crate::platform::windows::window::window_proc;
        let wp_call = |h: HWND, m: u32, w: usize, l: isize| {
            let _ = window_proc(h, m, WPARAM(w), LPARAM(l));
        };
        wp_call(HWND::default(), WM_ERASEBKGND, 0, 0);
        wp_call(HWND::default(), WM_NCDESTROY, 0, 0);
        let cs_null = CREATESTRUCTW::default();
        wp_call(cur_hwnd, WM_NCCREATE, 0, &raw const cs_null as isize);
        let cs_ptr = CREATESTRUCTW {
            lpCreateParams: std::ptr::null_mut(),
            ..Default::default()
        };
        wp_call(cur_hwnd, WM_NCCREATE, 0, &raw const cs_ptr as isize);
        wp_call(cur_hwnd, WM_ERASEBKGND, 0, 0);
        let hdc = GetDC(Some(cur_hwnd));
        wp_call(cur_hwnd, WM_ERASEBKGND, hdc.0 as usize, 0);
        let _ = ReleaseDC(Some(cur_hwnd), hdc);
        wp_call(cur_hwnd, WM_GETOBJECT, 0, OBJID_CLIENT.0 as isize);
        wp_call(cur_hwnd, WM_NCHITTEST, 0, 0);
        let mut wr_cur = RECT::default();
        let _ = GetWindowRect(cur_hwnd, &mut wr_cur);
        let cur_pt = (((wr_cur.top + 40) & 0xFFFF) << 16) | ((wr_cur.left + 40) & 0xFFFF);
        wp_call(cur_hwnd, WM_NCHITTEST, 0, cur_pt as isize);
        cur_bridge.post_command(
            cur_hwnd,
            crate::platform::windows::window::HwndCommand::SetCursor(Cursor::Grab),
        );
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, Some(cur_hwnd), 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        wp_call(cur_hwnd, WM_NCMOUSEMOVE, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_NCMOUSEMOVE, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_MOUSELEAVE, 0, 0);
        wp_call(cur_hwnd, WM_NCMOUSEMOVE, HTCLIENT as usize, 0);
        wp_call(cur_hwnd, WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_NCLBUTTONUP, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_NCLBUTTONUP, HTMAXBUTTON as usize, 0);
        wp_call(cur_hwnd, WM_NCMOUSELEAVE, 0, 0);
        wp_call(cur_hwnd, WM_MOUSEMOVE, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_MOUSEMOVE, 0, (12 << 16) | 12);
        wp_call(cur_hwnd, WM_MOUSELEAVE, 0, 0);
        wp_call(cur_hwnd, WM_LBUTTONDOWN, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_LBUTTONUP, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_LBUTTONDOWN, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_RBUTTONDOWN, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_RBUTTONUP, 0, (10 << 16) | 10);
        wp_call(cur_hwnd, WM_CAPTURECHANGED, 0, 0);
        let dpr_rc = RECT {
            left: -30000,
            top: -30000,
            right: -29760,
            bottom: -29800,
        };
        wp_call(cur_hwnd, WM_DPICHANGED, 0, &raw const dpr_rc as isize);
        wp_call(cur_hwnd, WM_DPICHANGED, 120, &raw const dpr_rc as isize);
        wp_call(cur_hwnd, WM_DPICHANGED, 96, &raw const dpr_rc as isize);
        toggle_zoom(cur_hwnd);
        let cur_style = GetWindowLongPtrW(cur_hwnd, GWL_STYLE);
        let _ = SetWindowLongPtrW(cur_hwnd, GWL_STYLE, cur_style | WS_MAXIMIZE.0 as isize);
        wp_call(cur_hwnd, WM_DPICHANGED, 120, &raw const dpr_rc as isize);
        toggle_zoom(cur_hwnd);
        let _ = SetWindowLongPtrW(cur_hwnd, GWL_STYLE, cur_style);
        wp_call(cur_hwnd, WM_SETTINGCHANGE, 0, 0);
        wp_call(cur_hwnd, WM_ENTERSIZEMOVE, 0, 0);
        wp_call(cur_hwnd, WM_CLOSE, 0, 0);
        wp_call(cur_hwnd, WM_UI_SHUTDOWN, 0, 0);
        let _ = DestroyWindow(cur_hwnd);
    }
    drop(cur_win);

    let mut host = Win32Host::create(&cfg, false).expect("host");
    host.bridge().push_input(InputKind::WindowScaleChanged {
        scale: ScaleFactor::new(1.5),
    });
    unsafe {
        let dpr_h = RECT {
            left: -30000,
            top: -30000,
            right: -29840,
            bottom: -29880,
        };
        let _ = SendMessageW(
            host.hwnd(),
            WM_DPICHANGED,
            Some(WPARAM(144)),
            Some(LPARAM(&raw const dpr_h as isize)),
        );
    }
    let _ = host.pump();
    let _ = host.drain_inputs();
    unsafe {
        let _ = SendMessageW(
            host.hwnd(),
            WM_SIZE,
            Some(WPARAM(SIZE_RESTORED as usize)),
            Some(LPARAM((140 << 16) | 180)),
        );
    }
    let _ = host.drain_inputs();
    host.set_title("x");
    host.set_dark_mode(true);
    host.set_chrome_layout(cl.clone());
    host.minimize();
    host.toggle_maximize();
    host.open_external_url("https://example.invalid");
    assert_eq!(isolation.take_captured_spawns().len(), 1);
    let mut a11y_win = Window::new(
        WindowId::new(2, 1),
        "a11y",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    host.sync_a11y(&mut a11y_win);
    host.bridge().set_a11y_activated(true);
    host.sync_a11y(&mut a11y_win);
    host.sync_a11y(&mut a11y_win);
    {
        let hwnd = host.hwnd();
        for fail_at in 0..=4u8 {
            let _ = Win32DCompPresenter::new_with(
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::NoAdapter)
                    } else {
                        unsafe { DCompositionCreateDevice2(None::<&IUnknown>) }
                            .map_err(crate::render::capacity::surface_err)
                    }
                },
                &mut |dev| {
                    if fail_at == 1 {
                        Err(RenderError::NoAdapter)
                    } else {
                        unsafe { dev.CreateTargetForHwnd(hwnd, false) }
                            .map_err(crate::render::capacity::surface_err)
                    }
                },
                &mut |dev| {
                    if fail_at == 2 {
                        Err(RenderError::NoAdapter)
                    } else {
                        unsafe { dev.CreateVisual() }.map_err(crate::render::capacity::surface_err)
                    }
                },
                &mut |_vis, _tgt| {
                    if fail_at == 3 {
                        Err(RenderError::NoAdapter)
                    } else {
                        Ok(())
                    }
                },
            );
        }
        let _ = with_imc(hwnd, |himc| {
            let _ = query_imm_comp_string(himc, GCS_COMPSTR, None);
        });
        let mut ime_evs = Vec::new();
        handle_ime_composition(hwnd, LPARAM(GCS_RESULTSTR.0 as isize), &mut ime_evs);
        handle_ime_composition(hwnd, LPARAM(GCS_COMPSTR.0 as isize), &mut ime_evs);
        let (mut ime_act, mut ime_ed) = (false, None);
        let snap = EditorImeSnapshot {
            editor_id: 7,
            text: "hi".into(),
            caret_rect: crate::math::LogicalRect::new(px(1.0), px(1.0), px(1.5), px(14.0)),
        };
        sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, Some(&snap), 1.0);
        sync_ime_snapshot(hwnd, &mut ime_act, &mut ime_ed, None, 1.0);
        let _ = handle_nccalcsize(hwnd, WPARAM(0), LPARAM(0));
        let mut ncr = RECT {
            left: 0,
            top: 0,
            right: 200,
            bottom: 200,
        };
        let _ = handle_nccalcsize(hwnd, WPARAM(0), LPARAM(&raw mut ncr as isize));
        unsafe {
            let old_style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, old_style | WS_MAXIMIZE.0 as isize);
            let _ = handle_nccalcsize(hwnd, WPARAM(0), LPARAM(&raw mut ncr as isize));
            let mut nccp = NCCALCSIZE_PARAMS::default();
            let _ = handle_nccalcsize(hwnd, WPARAM(1), LPARAM(&raw mut nccp as isize));
            let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, old_style);
            let old_ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let _ = SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                old_ex | (WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE).0 as isize,
            );
            let _ = SetLayeredWindowAttributes(
                hwnd,
                windows::Win32::Foundation::COLORREF(0),
                0,
                LWA_ALPHA,
            );
            let _ = SetWindowPos(
                hwnd,
                None,
                -30000,
                -30000,
                100,
                100,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let lp_pt = (((wr.top + 50) & 0xFFFF) << 16) | ((wr.left + 50) & 0xFFFF);
            let _ = handle_nchittest(hwnd, LPARAM(lp_pt as isize), &cl);
            let _ = ShowWindow(hwnd, SW_HIDE);
            toggle_zoom(hwnd);
            toggle_zoom(hwnd);
            let _ = ShowWindow(hwnd, SW_HIDE);

            let send = |m: u32, w: usize, l: isize| {
                let _ = SendMessageW(hwnd, m, Some(WPARAM(w)), Some(LPARAM(l)));
            };
            let cs_null = CREATESTRUCTW::default();
            send(WM_NCCREATE, 0, &raw const cs_null as isize);
            send(WM_ERASEBKGND, 0, 0);
            let hdc = GetDC(Some(hwnd));
            send(WM_ERASEBKGND, hdc.0 as usize, 0);
            let _ = ReleaseDC(Some(hwnd), hdc);
            send(WM_GETOBJECT, 0, OBJID_CLIENT.0 as isize);
            let mut a11y_win_active = Window::new(
                WindowId::new(2, 2),
                "a11y-active",
                LogicalSize::new(px(100.0), px(100.0)),
                ScaleFactor::ONE,
            );
            host.sync_a11y(&mut a11y_win_active);
            send(WM_UI_CMD, 0, 0);
            a11y_win_active.set_title("a11y-updated");
            host.sync_a11y(&mut a11y_win_active);
            send(WM_UI_CMD, 0, 0);
            send(WM_NCHITTEST, 0, 0);
            send(WM_NCMOUSEMOVE, HTMAXBUTTON as usize, 0);
            send(WM_NCMOUSEMOVE, HTMAXBUTTON as usize, 0);
            send(WM_NCMOUSEMOVE, HTCLIENT as usize, 0);
            send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, 0);
            send(WM_NCLBUTTONUP, HTMAXBUTTON as usize, 0);
            let _ = ShowWindow(hwnd, SW_HIDE);
            send(WM_NCMOUSELEAVE, 0, 0);
            send(WM_LBUTTONDOWN, 0, (10 << 16) | 10);
            send(WM_CAPTURECHANGED, 0, 0);
            send(WM_ENTERSIZEMOVE, 0, 0);
            send(WM_ENTERMENULOOP, 0, 0);
            send(WM_EXITSIZEMOVE, 0, 0);
            send(WM_EXITMENULOOP, 0, 0);
            let wp = WINDOWPOS {
                hwnd,
                hwndInsertAfter: HWND::default(),
                x: 0,
                y: 0,
                cx: 120,
                cy: 120,
                flags: SWP_NOACTIVATE | SWP_NOZORDER,
            };
            send(WM_WINDOWPOSCHANGED, 0, &raw const wp as isize);
            let mut mmi = MINMAXINFO::default();
            send(WM_GETMINMAXINFO, 0, &raw mut mmi as isize);
            send(WM_SETCURSOR, 0, HTCLIENT as isize);
            send(WM_SETCURSOR, 0, HTCAPTION as isize);
            host.set_cursor(Cursor::Grab);
            send(WM_SETCURSOR, 0, HTCLIENT as isize);
            let dpr_rc = RECT {
                left: -30000,
                top: -30000,
                right: -29760,
                bottom: -29800,
            };
            send(WM_DPICHANGED, 120, &raw const dpr_rc as isize);
            send(WM_SIZE, SIZE_MINIMIZED as usize, 0);
            send(WM_SIZE, SIZE_RESTORED as usize, (120 << 16) | 120);
            send(WM_SETFOCUS, 0, 0);
            send(WM_KILLFOCUS, 0, 0);
            send(WM_SETTINGCHANGE, 0, 0);
            send(WM_MOUSEMOVE, 0, (10 << 16) | 10);
            send(WM_MOUSEMOVE, 0, (12 << 16) | 12);
            send(WM_MOUSELEAVE, 0, 0);
            send(WM_LBUTTONUP, 0, (10 << 16) | 10);
            send(WM_LBUTTONDOWN, 0, (10 << 16) | 10);
            send(WM_RBUTTONDOWN, 0, (10 << 16) | 10);
            send(WM_RBUTTONUP, 0, (10 << 16) | 10);
            send(WM_LBUTTONUP, 0, (10 << 16) | 10);
            send(WM_MOUSEWHEEL, 0, (10 << 16) | 10);
            send(WM_MOUSEWHEEL, 120 << 16, (10 << 16) | 10);
            send(WM_MOUSEHWHEEL, 120 << 16, (10 << 16) | 10);
            send(WM_KEYDOWN, 0xE5, 0);
            send(WM_KEYDOWN, 0x0D, 0);
            send(WM_KEYUP, 0x0D, 0);
            send(WM_CHAR, 0xD83D, 0);
            send(WM_CHAR, 0xDE00, 0);
            send(WM_CHAR, b'a' as usize, 0);
            send(WM_IME_STARTCOMPOSITION, 0, 0);
            send(WM_IME_COMPOSITION, 0, GCS_COMPSTR.0 as isize);
            send(WM_IME_ENDCOMPOSITION, 0, 0);
            send(WM_CLOSE, 0, 0);
            send(WM_LBUTTONDOWN, 0, (10 << 16) | 10);
            send(WM_UI_SHUTDOWN, 0, 0);
        }
    }
}

#[doc(hidden)]
pub fn verify_render_backend() {
    verify_capacity_hardening();
}

#[doc(hidden)]
pub fn verify_capacity_hardening() {
    use crate::{
        animation::MotionTable,
        render::{
            capacity::{
                AUX_TARGET_QUANTUM, BufferDamage, DamageTracker, SURFACE_CAPACITY_QUANTUM,
                clamp_u32_rect, expand_u32_rect_for_f32, quantize_aux_capacity,
                quantize_surface_capacity, rect_u32_overlaps_f32_padded, rects_overlap_padded,
                select_adapter_mode, should_trim_capacity, surface_err, union_u32_rect,
                uv_subregion_params,
            },
            types::{RenderDamage, RendererBackend},
        },
        scene::DisplayList,
        text::atlas::GlyphAtlas,
    };

    let d_empty = RenderDamage::Empty;
    let d_part = RenderDamage::Partial([10, 10, 20, 20]);
    let d_full = RenderDamage::Full;
    let d_part_copy = d_part;
    assert_eq!(d_part, d_part_copy);
    assert_ne!(d_empty, d_part);
    assert_ne!(d_part, d_full);
    assert_ne!(format!("{d_empty:?}"), format!("{d_full:?}"));

    let mut bd = BufferDamage::Clean;
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Empty);
    bd.union_with(RenderDamage::Empty);
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Empty);
    bd.union_with(RenderDamage::Partial([10, 10, 0, 10]));
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Empty);
    bd.union_with(RenderDamage::Partial([10, 10, 10, 0]));
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Empty);

    bd.union_with(RenderDamage::Partial([10, 10, 20, 20]));
    assert_eq!(
        bd.into_render_damage((100, 100)),
        RenderDamage::Partial([10, 10, 20, 20])
    );
    bd.union_with(RenderDamage::Empty);
    bd.union_with(RenderDamage::Partial([20, 20, 20, 20]));
    assert_eq!(
        bd.into_render_damage((100, 100)),
        RenderDamage::Partial([10, 10, 30, 30])
    );
    assert_eq!(
        BufferDamage::Rect([200, 200, 10, 10]).into_render_damage((100, 100)),
        RenderDamage::Empty
    );
    bd.union_with(RenderDamage::Partial([0, 0, 95, 95]));
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Full);
    bd.union_with(RenderDamage::Full);
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Full);
    bd.union_with(RenderDamage::Partial([1, 1, 2, 2]));
    assert_eq!(bd.into_render_damage((100, 100)), RenderDamage::Full);

    let mut tracker = DamageTracker::new(3);
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Full);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);
    tracker.mark_rendered(0);
    tracker.mark_rendered(1);
    tracker.mark_rendered(2);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);
    tracker.mark_presented();
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Empty);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);

    tracker.record_frame_damage(RenderDamage::Empty);
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Empty);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);

    tracker.record_frame_damage(RenderDamage::Partial([250, 250, 20, 20]));
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Empty);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);
    tracker.mark_rendered(0);
    tracker.mark_rendered(1);
    tracker.mark_rendered(2);
    tracker.mark_presented();

    tracker.record_frame_damage(RenderDamage::Partial([10, 10, 20, 20]));
    assert_eq!(
        tracker.render_rect_for(0, (200, 200)),
        RenderDamage::Partial([10, 10, 20, 20])
    );
    assert_eq!(
        tracker.present_rect_for((200, 200)),
        RenderDamage::Partial([10, 10, 20, 20])
    );

    tracker.record_frame_damage(RenderDamage::Partial([50, 50, 20, 20]));
    assert_eq!(
        tracker.render_rect_for(0, (200, 200)),
        RenderDamage::Partial([10, 10, 60, 60])
    );
    assert_eq!(
        tracker.present_rect_for((200, 200)),
        RenderDamage::Partial([10, 10, 60, 60])
    );

    tracker.mark_rendered(0);
    tracker.record_frame_damage(RenderDamage::Partial([80, 10, 10, 10]));
    assert_eq!(
        tracker.render_rect_for(0, (200, 200)),
        RenderDamage::Partial([80, 10, 10, 10])
    );
    assert_eq!(
        tracker.render_rect_for(1, (200, 200)),
        RenderDamage::Partial([10, 10, 80, 60])
    );
    assert_eq!(
        tracker.present_rect_for((200, 200)),
        RenderDamage::Partial([10, 10, 80, 60])
    );

    tracker.mark_rendered(1);
    tracker.mark_presented();
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Empty);

    tracker.record_frame_damage(RenderDamage::Full);
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Full);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);

    tracker.mark_presented();
    tracker.invalidate_all();
    assert_eq!(tracker.render_rect_for(0, (200, 200)), RenderDamage::Full);
    assert_eq!(tracker.present_rect_for((200, 200)), RenderDamage::Full);

    struct MinimalBackend(u64);
    impl RendererBackend for MinimalBackend {
        fn backend_name(&self) -> &'static str {
            "minimal"
        }
        fn completed_fence(&self) -> u64 {
            self.0
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.0 += 1;
            Ok(RenderStats::default())
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Ok(RgbaImage {
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            })
        }
    }

    let mut mb = MinimalBackend(0);
    let dl = DisplayList::default();
    let mot = MotionTable::default();
    let mut atl = GlyphAtlas::default();
    mb.set_frame_damage(RenderDamage::Partial([0, 0, 8, 8]));
    mb.set_in_modal_loop(true);
    assert!(mb.resize_surface(10, 10).is_ok());
    assert!(mb.trim_idle_resources().is_ok());
    assert_eq!(mb.last_gpu_time_us(), 0.0);
    assert!(mb.render_motion_only(&dl, &mot, &mut atl).is_ok());
    assert_eq!(mb.completed_fence(), 1);
    assert_eq!(mb.backend_name(), "minimal");
    assert!(mb.readback().is_ok());

    let mode = BackendMode::default();
    assert_eq!(mode, BackendMode::Auto);
    assert!(!select_adapter_mode(BackendMode::Hardware, Ok::<bool, ()>).unwrap());
    assert!(select_adapter_mode(BackendMode::Software, Ok::<bool, ()>).unwrap());
    assert!(
        select_adapter_mode(BackendMode::Auto, |fb| if fb { Ok(true) } else { Err(()) }).unwrap()
    );
    assert!(select_adapter_mode(BackendMode::Auto, |_| Err::<(), ()>(())).is_err());

    assert_eq!(
        quantize_surface_capacity((100, 100), (0, 0), 16384),
        (512, 512)
    );
    assert_eq!(
        quantize_surface_capacity((300, 300), (512, 512), 16384),
        (1024, 1024)
    );
    assert_eq!(
        quantize_surface_capacity((2000, 2000), (0, 0), 1024),
        (1024, 1024)
    );
    assert_eq!(quantize_aux_capacity((400, 400), (0, 0)), (512, 512));
    assert_eq!(
        quantize_aux_capacity((400, 400), (1024, 1024)),
        (1024, 1024)
    );
    assert!(!should_trim_capacity(
        (0, 512),
        (512, 512),
        AUX_TARGET_QUANTUM
    ));
    assert!(!should_trim_capacity(
        (512, 0),
        (512, 512),
        AUX_TARGET_QUANTUM
    ));
    assert!(!should_trim_capacity(
        (512, 512),
        (512, 512),
        AUX_TARGET_QUANTUM
    ));
    assert!(should_trim_capacity(
        (2048, 1024),
        (1024, 1024),
        SURFACE_CAPACITY_QUANTUM
    ));
    assert!(should_trim_capacity(
        (1024, 2048),
        (1024, 1024),
        SURFACE_CAPACITY_QUANTUM
    ));
    assert!(should_trim_capacity((1024, 1024), (512, 512), 2048));
    assert!(!should_trim_capacity((1024, 1024), (1024, 768), 512));

    let (scale, lo, hi) = uv_subregion_params((100, 200), (200, 400));
    assert!((scale[0] - 0.5).abs() < 1e-5);
    assert!((scale[1] - 0.5).abs() < 1e-5);
    assert!(lo[0] > 0.0 && hi[0] < 0.5);

    assert!(rects_overlap_padded(
        [10.0, 10.0, 20.0, 20.0],
        [32.0, 10.0, 10.0, 10.0],
        5.0
    ));
    assert!(!rects_overlap_padded(
        [10.0, 10.0, 20.0, 20.0],
        [50.0, 10.0, 10.0, 10.0],
        5.0
    ));
    assert!(rect_u32_overlaps_f32_padded(
        [10, 10, 20, 20],
        [28.0, 12.0, 10.0, 10.0],
        4.0
    ));
    assert_eq!(
        union_u32_rect([10, 20, 30, 40], [25, 10, 50, 20]),
        [10, 10, 65, 50]
    );
    assert_eq!(
        clamp_u32_rect([90, 90, 50, 50], (100, 100)),
        Some([90, 90, 10, 10])
    );
    assert_eq!(clamp_u32_rect([100, 100, 10, 10], (100, 100)), None);
    assert_eq!(
        expand_u32_rect_for_f32([10, 10, 10, 10], [20.0, 20.0, 10.0, 10.0], 4.0, (100, 100)),
        [10, 10, 24, 24]
    );

    #[cfg(not(target_os = "windows"))]
    {
        use crate::render::capacity::{device_init_err, readback_err};
        assert!(matches!(device_init_err("e"), RenderError::DeviceInit(_)));
        assert!(matches!(readback_err("e"), RenderError::Readback(_)));
    }
    assert_eq!(
        std::mem::discriminant(&surface_err("e")),
        std::mem::discriminant(&RenderError::Surface(SmolStr::default()))
    );
}

#[doc(hidden)]
pub fn verify_damage_and_motion_hardening() {
    use std::{collections::VecDeque, sync::Arc};

    use crate::{
        animation::{AnimationTimeline, MotionTable, PropertyKind},
        app::{DamageState, clamp_damage, quantize_damage_px},
        chart::{GpuChartGlow, GpuChartVertex, TessellatedChart},
        math::{Affine2D, Vec2},
        render::types::{RenderDamage, RendererBackend},
        scene::{BackdropBlurItem, ChartDrawItem, DisplayList, EffectQuad, TexQuad, TexSource},
        style::{Clip, FocusRingStyle, LayoutStyle, ShadowStyle, VisualStyle},
        text::{atlas::GlyphAtlas, edit::TextEditor, shaper::TextContent},
        tree::{FocusPolicy, TextNodeId},
    };

    let d_empty = DamageState::Empty;
    let d_part = DamageState::Partial([10.4, 20.2, 30.1, 40.3]);
    let d_full = DamageState::Full;
    let d_copy = d_part;
    assert_eq!(d_copy, d_part);
    assert_ne!(d_empty, d_full);
    assert!(!format!("{d_empty:?}{d_part:?}{d_full:?}").is_empty());

    assert_eq!(clamp_damage(None, [100, 100]), DamageState::Empty);
    assert_eq!(
        clamp_damage(Some([200.0, 200.0, 20.0, 20.0]), [100, 100]),
        DamageState::Empty
    );
    assert_eq!(
        clamp_damage(Some([10.0, 20.0, 30.0, 40.0]), [100, 100]),
        DamageState::Partial([10.0, 20.0, 30.0, 40.0])
    );

    assert_eq!(
        quantize_damage_px(DamageState::Empty, [100, 100]),
        RenderDamage::Empty
    );
    assert_eq!(
        quantize_damage_px(DamageState::Full, [100, 100]),
        RenderDamage::Full
    );
    assert_eq!(
        quantize_damage_px(DamageState::Partial([0.0, 0.0, 100.0, 100.0]), [100, 100]),
        RenderDamage::Full
    );
    assert_eq!(
        quantize_damage_px(DamageState::Partial([100.0, 100.0, 0.0, 0.0]), [100, 100]),
        RenderDamage::Empty
    );
    assert_eq!(
        quantize_damage_px(d_part, [100, 100]),
        RenderDamage::Partial([10, 20, 31, 41])
    );

    struct RecBackend {
        pending: RenderDamage,
        recorded: Vec<RenderDamage>,
        skips: VecDeque<bool>,
        fence: u64,
    }
    impl RendererBackend for RecBackend {
        fn backend_name(&self) -> &'static str {
            "rec"
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
        fn set_frame_damage(&mut self, damage: RenderDamage) {
            self.pending = damage;
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.recorded.push(self.pending);
            self.fence += 1;
            let skipped = self.skips.pop_front().unwrap_or(false);
            Ok(RenderStats {
                backend_name: "rec",
                skipped,
                ..Default::default()
            })
        }
        fn render_motion_only(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.recorded.push(self.pending);
            self.fence += 1;
            let skipped = self.skips.pop_front().unwrap_or(false);
            Ok(RenderStats {
                backend_name: "rec",
                skipped,
                ..Default::default()
            })
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("rec".into()))
        }
    }

    let mut app = App::new();
    let wid = app.create_window(
        "dmg-fixes",
        LogicalSize::new(px(200.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let (vis_box, off_box) = {
        let w = app.window_mut(wid).unwrap();
        let r = w.root();
        let vis = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .unwrap();
        let off = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(400.0), px(400.0))
                    .size(px(20.0), px(20.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .unwrap();
        (vis, off)
    };
    let mut rb = RecBackend {
        pending: RenderDamage::Full,
        recorded: Vec::new(),
        skips: VecDeque::new(),
        fence: 0,
    };

    let init = app.step_window_with(wid, 0.016, 0.016, &mut rb).unwrap();
    assert!(init.did_render);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    app.window_mut(wid).unwrap().mark_paint_dirty(off_box);
    let off_out = app.step_window_with(wid, 0.032, 0.016, &mut rb).unwrap();
    assert_eq!(off_out.damage_rect, None);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Empty));

    let _ = app
        .window_mut(wid)
        .unwrap()
        .set_layout_style(
            vis_box,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(20.0), px(10.0))
                .size(px(20.0), px(20.0)),
        )
        .unwrap();
    assert!(app.flush_window_layout(wid));
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let post_flush = app.step_window_with(wid, 0.048, 0.016, &mut rb).unwrap();
    assert_eq!(post_flush.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    rb.skips.push_back(true);
    app.window_mut(wid).unwrap().mark_paint_dirty(vis_box);
    let skip_struct = app.step_window_with(wid, 0.064, 0.016, &mut rb).unwrap();
    assert!(skip_struct.render_stats.skipped);
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let retry_struct = app.step_window_with(wid, 0.080, 0.016, &mut rb).unwrap();
    assert!(retry_struct.did_render);
    assert_eq!(retry_struct.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.8);
    let bind_mot = app.step_window_with(wid, 0.096, 0.016, &mut rb).unwrap();
    assert!(bind_mot.did_render);

    rb.skips.push_back(true);
    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.5);
    let skip_mot = app.step_window_with(wid, 0.112, 0.016, &mut rb).unwrap();
    assert!(skip_mot.render_stats.skipped);
    assert!(app.window(wid).unwrap().tree().dirty.full_paint);
    let retry_mot = app.step_window_with(wid, 0.128, 0.016, &mut rb).unwrap();
    assert!(retry_mot.motion_only_update);
    assert!(retry_mot.did_render);
    assert!(!app.window(wid).unwrap().tree().dirty.full_paint);
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));

    rb.skips.push_back(true);
    app.window_mut(wid)
        .unwrap()
        .set_motion_scalar(vis_box, PropertyKind::Opacity, 0.25);
    let skip_mot2 = app.step_window_with(wid, 0.144, 0.016, &mut rb).unwrap();
    assert!(skip_mot2.render_stats.skipped);
    app.window_mut(wid).unwrap().mark_paint_dirty(vis_box);
    let trans_struct = app.step_window_with(wid, 0.160, 0.016, &mut rb).unwrap();
    assert!(!trans_struct.motion_only_update);
    assert_eq!(trans_struct.damage_rect, Some([0.0, 0.0, 200.0, 200.0]));
    assert_eq!(rb.recorded.pop(), Some(RenderDamage::Full));
    assert_eq!(rb.backend_name(), "rec");
    assert!(rb.completed_fence() > 0);
    assert!(rb.readback().is_err());

    let mut app_m = App::new();
    let wid_m = app_m.create_window(
        "motion-bounds",
        LogicalSize::new(px(400.0), px(400.0)),
        ScaleFactor::ONE,
    );
    let (parent_box, shadow_box, empty_node) = {
        let w = app_m.window_mut(wid_m).unwrap();
        let r = w.root();
        let parent_box = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(40.0), px(40.0))
                    .size(px(40.0), px(40.0)),
                VisualStyle::default()
                    .with_background(Color::WHITE)
                    .with_focus_ring(FocusRingStyle {
                        width: px(3.0),
                        offset: px(4.0),
                        color: Color::hex(0x38BDF8),
                    }),
            )
            .unwrap();
        let _overflow_child = w
            .create_box(
                parent_box,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(70.0), px(0.0))
                    .size(px(30.0), px(20.0)),
                VisualStyle::default().with_background(Color::hex(0xF43F5E)),
            )
            .unwrap();
        let shadow_box = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(200.0), px(200.0))
                    .size(px(30.0), px(30.0)),
                VisualStyle::default()
                    .with_background(Color::WHITE)
                    .with_shadow(ShadowStyle {
                        color: Color::BLACK,
                        offset: LogicalPoint::new(px(-6.0), px(8.0)),
                        blur: px(10.0),
                        spread: px(2.0),
                    }),
            )
            .unwrap();
        let empty_node = w
            .create_box(
                r,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(300.0), px(300.0))
                    .size(px(0.0), px(0.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let _ = Clip::None;
        (parent_box, shadow_box, empty_node)
    };

    let mut mt = MotionTable::new();
    let (o_parent, i_parent, _) = mt.bind_node_full(
        parent_box,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [40.0, 40.0, 40.0, 40.0],
        Affine2D::IDENTITY,
        false,
    );
    let (_, i_layer, l_shadow) = mt.bind_node_full(
        shadow_box,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [200.0, 200.0, 30.0, 30.0],
        Affine2D::IDENTITY,
        true,
    );
    let _ = mt.bind_node_full(
        empty_node,
        0,
        Vec2::ZERO,
        1.0,
        Default::default(),
        true,
        [0.0; 4],
        Affine2D::IDENTITY,
        false,
    );

    let mut dl = DisplayList::default();
    dl.reset([400, 400], Color::BLACK);
    let inner_clip = dl.push_clip([30.0, 30.0, 160.0, 160.0], [0.0; 4], i_parent);
    let nested_clip = dl.push_clip([35.0, 35.0, 150.0, 150.0], [0.0; 4], i_parent);
    let _ = (inner_clip, nested_clip);
    dl.emit_quad(EffectQuad::solid(
        [40.0, 40.0, 40.0, 40.0],
        [0.0; 4],
        [1.0; 4],
        0,
        o_parent,
    ));
    dl.emit_quad(EffectQuad {
        rect: [33.0, 33.0, 54.0, 54.0],
        radii: [0.0; 4],
        fills: [[0.0; 4]; 2],
        border_shadow: [[1.0; 4], [0.0; 4]],
        metrics: [3.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        meta: [0, 0, i_parent, 1, 0, 0],
    });
    dl.emit_quad(EffectQuad::solid(
        [110.0, 40.0, 30.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.emit_quad(EffectQuad::solid(
        [250.0, 250.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 10.0, 10.0],
        [0.0; 4],
        [1.0; 4],
        0,
        0,
    ));
    dl.emit_quad(EffectQuad {
        rect: [200.0, 200.0, 30.0, 30.0],
        radii: [0.0; 4],
        fills: [[1.0; 4], [0.0; 4]],
        border_shadow: [[0.0; 4], [1.0; 4]],
        metrics: [2.0, 10.0, 2.0, 0.0, -6.0, 8.0],
        meta: [0, 0, l_shadow, 1, 0, 0],
    });
    dl.emit_tex_quad(
        TexQuad {
            rect: [120.0, 42.0, 18.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, i_parent, TexQuad::MODE_MASK, 0],
        },
        TexSource::Atlas(0),
    );
    dl.emit_chart(ChartDrawItem {
        clip_id: 0,
        motion_id: i_parent,
        tess: Arc::new(TessellatedChart {
            vertices: vec![
                GpuChartVertex {
                    pos: [45.0, 95.0],
                    color: [1.0; 4],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                },
                GpuChartVertex {
                    pos: [150.0, 110.0],
                    color: [1.0; 4],
                    aa_coord: 0.0,
                    aa_feather: 1.0,
                },
            ],
            indices: vec![0, 1, 0],
            glows: Vec::new(),
        }),
    });
    dl.emit_chart(ChartDrawItem {
        clip_id: 0,
        motion_id: i_parent,
        tess: Arc::new(TessellatedChart::default()),
    });
    dl.emit_chart_glow(GpuChartGlow {
        bounds: [145.0, 105.0, 165.0, 125.0],
        motion_id: i_parent,
        max_r: 12.0,
        ..Default::default()
    });
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [42.0, 42.0, 36.0, 36.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: i_layer,
        pad: 0,
    });
    dl.pop_clip();
    dl.push_clip([0.0, 0.0, 10.0, 10.0], [0.0; 4], 999);
    dl.emit_quad(EffectQuad::solid(
        [110.0, 40.0, 20.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        i_parent,
    ));
    dl.pop_clip();
    dl.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 5.0, 5.0],
        [0.0; 4],
        [1.0; 4],
        0,
        999,
    ));
    let mut bad_clip_q =
        EffectQuad::solid([110.0, 40.0, 20.0, 20.0], [0.0; 4], [1.0; 4], 0, i_parent);
    bad_clip_q.meta[1] = 999;
    dl.quads.push(bad_clip_q);

    mt.sync_bounds_from_display_list(&dl);

    let mut tl = AnimationTimeline::new();
    tl.set_scalar(parent_box, PropertyKind::TranslateX, 10.0);
    tl.set_scalar(shadow_box, PropertyKind::TranslateY, 5.0);
    tl.set_scalar(empty_node, PropertyKind::TranslateX, 4.0);
    let res = mt.refresh_from_timeline_damage(&tl);
    assert!(res.changed && res.affine_changed);
    let dmg = res.damage.expect("expanded damage");
    assert!(dmg[0] <= 31.0);
    assert!(dmg[1] <= 31.0);
    assert!(dmg[0] + dmg[2] >= 180.0);
    assert!(dmg[1] + dmg[3] >= 247.0);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let hwid = headless
        .create_window(
            "wake-caret",
            LogicalSize::new(px(200.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    assert!(headless.step_window(hwid, 16.0).is_ok());
    let (ed, reset_s) = {
        let w = headless.window_mut(hwid).unwrap();
        assert!(w.next_wake_deadline_s(f64::NAN).is_none());
        assert!(w.next_wake_deadline_s(0.1).is_none());
        let r = w.root();
        let ed = w
            .create_text(
                r,
                TextNodeId(88),
                LayoutStyle::default().size(px(120.0), px(24.0)),
                VisualStyle::default(),
                TextContent::plain("abc"),
            )
            .unwrap();
        w.set_focus_policy(ed, FocusPolicy::TabStop);
        w.set_tooltip(ed, Some("tip".into()));
        w.insert_editor(ed, TextEditor::with_text("abc"));
        w.focus_node(ed, false);
        (ed, w.clock_s())
    };
    assert!(headless.step_window(hwid, 16.0).is_ok());
    {
        let w = headless.window(hwid).unwrap();
        let d0 = w
            .next_wake_deadline_s(reset_s + 0.1)
            .expect("caret blink wake");
        assert!((d0 - (reset_s + 0.53)).abs() < 1e-6);
        let d1 = w
            .next_wake_deadline_s(reset_s + 0.6)
            .expect("second blink wake");
        assert!((d1 - (reset_s + 1.06)).abs() < 1e-6);
    }
    let ed_center = headless
        .window(hwid)
        .unwrap()
        .node_rect(ed)
        .unwrap()
        .center();
    headless.inject_input(
        hwid,
        InputKind::PointerMove {
            position: ed_center,
            modifiers: Modifiers::empty(),
        },
    );
    {
        let w = headless.window_mut(hwid).unwrap();
        w.mark_paint_dirty(ed);
        let now = w.clock_s();
        assert!(w.next_timer_deadline_s().is_some());
        let d_active_tip = w
            .next_wake_deadline_s(now + 0.001)
            .expect("pacer + tooltip + caret wake");
        assert!(d_active_tip <= now + 0.53);
    }
    assert!(headless.step_window(hwid, 16.0).is_ok());
    {
        let w = headless.window(hwid).unwrap();
        let now = w.clock_s();
        let tip_dl = w.next_timer_deadline_s().expect("tooltip dwell timer");
        let d_tip_caret = w
            .next_wake_deadline_s(now + 0.001)
            .expect("tooltip + caret wake");
        assert!(d_tip_caret <= tip_dl);
    }
    headless.window_mut(hwid).unwrap().set_reduce_motion(true);
    headless.inject_input(hwid, InputKind::PointerLeave);
    assert!(headless.step_window(hwid, 16.0).is_ok());
    assert!(
        headless
            .window(hwid)
            .unwrap()
            .next_wake_deadline_s(0.1)
            .is_none()
    );
}

#[doc(hidden)]
pub fn verify_desktop_hardening() {
    use std::{
        collections::VecDeque,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use crate::{
        animation::MotionTable,
        error::PlatformError,
        platform::types::{ChromeLayout, Clipboard, PlatformHost},
        render::types::RendererBackend,
        runtime::{
            desktop::DesktopApp,
            types::{
                ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig,
                WindowDelegate,
            },
        },
        scene::DisplayList,
        style::{Cursor, LayoutStyle, VisualStyle},
        text::{atlas::GlyphAtlas, edit::TextEditor, shaper::TextContent},
        tree::{FocusPolicy, TextNodeId},
    };

    struct DesktopMockHost {
        size: LogicalSize,
        scale: ScaleFactor,
        close_requested: bool,
        refresh_hz: f64,
        refresh_hz_steps: VecDeque<f64>,
        close_steps: VecDeque<bool>,
        dispatcher: Dispatcher,
        pump_steps: VecDeque<bool>,
        sleep_per_wait_ms: u64,
        input_batches: VecDeque<Vec<InputKind>>,
        waits: Vec<(bool, f64)>,
        hold_samples: Vec<f64>,
    }

    impl DesktopMockHost {
        fn new() -> Self {
            Self {
                size: LogicalSize::new(px(640.0), px(400.0)),
                scale: ScaleFactor::new(1.25),
                close_requested: false,
                refresh_hz: 60.0,
                refresh_hz_steps: VecDeque::new(),
                close_steps: VecDeque::new(),
                dispatcher: Dispatcher::new(),
                pump_steps: VecDeque::new(),
                sleep_per_wait_ms: 0,
                input_batches: VecDeque::new(),
                waits: Vec::new(),
                hold_samples: Vec::new(),
            }
        }
    }

    impl PlatformHost for DesktopMockHost {
        fn size(&self) -> LogicalSize {
            self.size
        }
        fn scale_factor(&self) -> ScaleFactor {
            self.scale
        }
        fn refresh_rate_hz(&self) -> f64 {
            self.refresh_hz
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            false
        }
        fn close_requested(&self) -> bool {
            self.close_requested
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn dispatcher(&self) -> Dispatcher {
            self.dispatcher.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _text: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _url: &str) {}
        fn set_title(&mut self, _title: &str) {}
        fn set_dark_mode(&mut self, _dark: bool) {}
        fn set_cursor(&mut self, _cursor: Cursor) {}
        fn set_chrome_layout(&mut self, _chrome: ChromeLayout) {}
        fn sync_ime_state(&mut self, _snapshot: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, window: &mut Window) {
            let _ = window.build_a11y_update();
        }
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            self.input_batches.pop_front().unwrap_or_default()
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            Vec::new()
        }
        fn pump(&mut self) -> bool {
            self.dispatcher.run_pending();
            if let Some(hz) = self.refresh_hz_steps.pop_front() {
                self.refresh_hz = hz;
            }
            if let Some(cr) = self.close_steps.pop_front() {
                self.close_requested = cr;
            }
            self.pump_steps.pop_front().unwrap_or(false)
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {}
        fn hold_before_input_sample(&mut self, ewma_frame_ms: f64, _will_reconfigure_resize: bool) {
            self.hold_samples.push(ewma_frame_ms);
        }
        fn wait_for_next_frame(&mut self, active: bool, wait_ms: f64) {
            self.waits.push((active, wait_ms));
            if self.sleep_per_wait_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.sleep_per_wait_ms));
            }
        }
    }

    struct DesktopMockRenderer {
        renders: usize,
        fence: u64,
        fail_resize: bool,
        fail_trim: bool,
        gpu_time_us: f64,
    }

    impl DesktopMockRenderer {
        fn new() -> Self {
            Self {
                renders: 0,
                fence: 0,
                fail_resize: false,
                fail_trim: false,
                gpu_time_us: 0.0,
            }
        }
    }

    impl RendererBackend for DesktopMockRenderer {
        fn backend_name(&self) -> &'static str {
            "mock"
        }
        fn resize_surface(&mut self, _w: u32, _h: u32) -> Result<(), RenderError> {
            if self.fail_resize {
                return Err(RenderError::Surface("resize fail".into()));
            }
            Ok(())
        }
        fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
            if self.fail_trim {
                return Err(RenderError::Surface("trim fail".into()));
            }
            Ok(())
        }
        fn last_gpu_time_us(&self) -> f64 {
            self.gpu_time_us
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.renders += 1;
            self.fence += 1;
            Ok(RenderStats {
                draw_calls: 1,
                backend_name: "mock",
                ..Default::default()
            })
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("mock".into()))
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
    }

    struct CloseMockDelegate {
        shutdown_called: bool,
        animating_batches: VecDeque<bool>,
        inputs_seen: usize,
    }

    impl CloseMockDelegate {
        fn new() -> Self {
            Self {
                shutdown_called: false,
                animating_batches: VecDeque::new(),
                inputs_seen: 0,
            }
        }
    }

    impl WindowDelegate for CloseMockDelegate {
        fn mount(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            ctx: &RuntimeContext,
        ) {
            assert!(!ctx.uses_macos_chrome());
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            self.inputs_seen += 1;
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            self.animating_batches.pop_front().unwrap_or(false)
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Pointer
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {
            self.shutdown_called = true;
        }
    }

    let mut host = DesktopMockHost::new();
    host.pump_steps.extend([true, true]);
    host.close_steps.extend([false, true]);
    host.input_batches.push_back(vec![]);
    host.input_batches.push_back(vec![
        InputKind::Key {
            code: KeyCode::Tab,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
        InputKind::CloseRequested,
    ]);
    let mut delegate = CloseMockDelegate::new();
    delegate.animating_batches.push_back(true);
    let mut renderer = DesktopMockRenderer::new();
    DesktopApp::run_with_host(
        &mut host,
        &mut renderer,
        &WindowConfig::default(),
        &mut delegate,
    )
    .unwrap();
    assert!(delegate.shutdown_called);
    assert_eq!(delegate.inputs_seen, 2);
    assert!(host.hold_samples.is_empty());
    let _ = host.set_clipboard_text("x");
    host.open_external_url("");
    host.set_title("t");
    host.set_dark_mode(true);
    host.minimize();
    host.toggle_maximize();
    host.close();
    assert_eq!(renderer.backend_name(), "mock");
    assert!(renderer.completed_fence() > 0);
    assert!(renderer.readback().is_err());
    assert!(renderer.trim_idle_resources().is_ok());
    delegate.set_maximized(false);

    let mut host_empty_close = DesktopMockHost::new();
    host_empty_close.pump_steps.push_back(true);
    host_empty_close.close_requested = true;
    let mut delegate_ec = CloseMockDelegate::new();
    let mut renderer_ec = DesktopMockRenderer::new();
    DesktopApp::run_with_host(
        &mut host_empty_close,
        &mut renderer_ec,
        &WindowConfig::default(),
        &mut delegate_ec,
    )
    .unwrap();
    assert!(delegate_ec.shutdown_called);
    assert_eq!(renderer_ec.renders, 0);

    let mut host_rs = DesktopMockHost::new();
    host_rs.pump_steps.push_back(true);
    host_rs
        .input_batches
        .push_back(vec![InputKind::WindowResized {
            size: LogicalSize::new(px(800.0), px(500.0)),
            scale: ScaleFactor::ONE,
        }]);
    let mut delegate_rs = CloseMockDelegate::new();
    let mut renderer_rs = DesktopMockRenderer::new();
    renderer_rs.fail_resize = true;
    assert!(
        DesktopApp::run_with_host(
            &mut host_rs,
            &mut renderer_rs,
            &WindowConfig::default(),
            &mut delegate_rs,
        )
        .is_err()
    );

    let mut host_tr = DesktopMockHost::new();
    host_tr.sleep_per_wait_ms = 20;
    host_tr.pump_steps.extend([true, true]);
    host_tr
        .input_batches
        .push_back(vec![InputKind::WindowResized {
            size: LogicalSize::new(px(900.0), px(500.0)),
            scale: ScaleFactor::ONE,
        }]);
    host_tr.input_batches.push_back(Vec::new());
    let mut delegate_tr = CloseMockDelegate::new();
    delegate_tr.animating_batches.push_back(true);
    let mut renderer_tr = DesktopMockRenderer::new();
    renderer_tr.fail_trim = true;
    assert!(
        DesktopApp::run_with_host_trim(
            &mut host_tr,
            &mut renderer_tr,
            &WindowConfig::default(),
            &mut delegate_tr,
            Duration::from_millis(10),
        )
        .is_err()
    );

    struct CaretAndDispatchDelegate {
        dispatcher: Option<Dispatcher>,
        tick_count: usize,
        dispatched_ran: Arc<AtomicBool>,
    }

    impl WindowDelegate for CaretAndDispatchDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            ctx: &RuntimeContext,
        ) {
            self.dispatcher = Some(ctx.dispatcher().clone());
            let r = window.root();
            let ed = window
                .create_text(
                    r,
                    TextNodeId(1),
                    LayoutStyle::default().size(px(160.0), px(24.0)),
                    VisualStyle::default(),
                    TextContent::plain("abc"),
                )
                .unwrap();
            window.set_focus_policy(ed, FocusPolicy::TabStop);
            window.insert_editor(ed, TextEditor::with_text("abc"));
            window.focus_node(ed, false);
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            self.tick_count += 1;
            if self.tick_count == 2
                && let Some(d) = self.dispatcher.as_ref()
            {
                let flag = Arc::clone(&self.dispatched_ran);
                d.post(move || {
                    flag.store(true, Ordering::SeqCst);
                });
            }
            self.tick_count <= 3
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {}
    }

    let mut host2 = DesktopMockHost::new();
    host2
        .pump_steps
        .extend([true, true, true, true, true, false]);
    host2
        .refresh_hz_steps
        .extend([60.0, 120.0, 120.0, 120.0, 120.0]);
    host2.input_batches.push_back(vec![InputKind::PointerLeave]);
    host2.input_batches.resize(5, Vec::new());

    let flag = Arc::new(AtomicBool::new(false));
    let mut delegate2 = CaretAndDispatchDelegate {
        dispatcher: None,
        tick_count: 0,
        dispatched_ran: Arc::clone(&flag),
    };
    let mut renderer2 = DesktopMockRenderer::new();
    renderer2.gpu_time_us = 12_000.0;

    DesktopApp::run_with_host(
        &mut host2,
        &mut renderer2,
        &WindowConfig::default(),
        &mut delegate2,
    )
    .unwrap();
    delegate2.set_maximized(false);

    assert!(flag.load(Ordering::SeqCst));
    assert!(host2.hold_samples.iter().any(|&ewma| ewma > 2.5));
    assert!(
        host2
            .waits
            .iter()
            .any(|&(active, ms)| active && ms <= 1000.0 / 120.0 + 0.5)
    );
    assert!(
        host2
            .waits
            .iter()
            .any(|&(active, ms)| !active && ms <= 250.0)
    );
}

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn verify_win32_hardening() {
    use std::{
        cell::RefCell,
        rc::Rc,
        sync::Arc,
        time::{Duration, Instant},
    };

    use parking_lot::Mutex;
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WPARAM},
        Graphics::Gdi::{
            ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
            GetDC, GetPixel, ReleaseDC, SelectObject,
        },
        UI::{
            Input::KeyboardAndMouse::{ReleaseCapture, SetActiveWindow, VK_F4},
            WindowsAndMessaging::{
                DestroyWindow, DispatchMessageW, GWL_STYLE, GetWindowLongPtrW, HTMAXBUTTON,
                IsWindow, IsZoomed, MSG, PM_REMOVE, PeekMessageW, SHOW_WINDOW_CMD, SW_MAXIMIZE,
                SW_RESTORE, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SendMessageW, SetWindowLongPtrW,
                TranslateMessage, WM_CAPTURECHANGED, WM_DISPLAYCHANGE, WM_DPICHANGED,
                WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE,
                WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP,
                WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NULL, WM_SYSKEYDOWN, WM_SYSKEYUP, WS_MAXIMIZE,
            },
        },
    };

    use crate::{
        kit::{context::UiContext, interactive::wire_click_handler},
        math::LogicalRect,
        platform::{
            types::PlatformHost,
            windows::{
                cursor::{Win32CursorBank, linear_premul_rgba_to_srgb_premul_bgra},
                event_loop::{EventHandleSlot, Win32EventLoop, create_event, signal_wake_handle},
                window::{
                    ComStaGuard, KYTRIX_CANVAS_BG_COLORREF, KYTRIX_CANVAS_LIGHT_BG_COLORREF,
                    Win32Host, Win32SharedBridge, Win32Window, default_create_config,
                    noop_post_create, real_show_window, replace_show_window,
                    resolve_monitor_refresh_rate, window_proc,
                },
            },
        },
        render::d3d12::renderer::D3d12Renderer,
        runtime::{
            desktop::DesktopApp,
            types::{
                ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig,
                WindowDelegate,
            },
        },
        style::{Cursor, LayoutStyle, VisualStyle},
        theme::{Theme, ThemeConfig},
        tree::NodeId,
    };

    static RECORDED_SHOWS: Mutex<Vec<(usize, i32)>> = Mutex::new(Vec::new());
    fn record_show(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
        RECORDED_SHOWS.lock().push((hwnd.0 as usize, cmd.0));
    }
    struct ShowWindowGuard(fn(HWND, SHOW_WINDOW_CMD));
    impl Drop for ShowWindowGuard {
        fn drop(&mut self) {
            let _ = replace_show_window(self.0);
        }
    }
    fn pack_pt(x: i32, y: i32) -> LPARAM {
        LPARAM(((x as u16) as isize) | (((y as u16) as isize) << 16))
    }
    fn test_cfg(dark_mode: bool) -> WindowConfig {
        WindowConfig {
            title: String::from("Kytrix Platform Hardening"),
            size: LogicalSize::new(px(320.0), px(240.0)),
            min_size: Some(LogicalSize::new(px(160.0), px(120.0))),
            max_size: Some(LogicalSize::new(px(1600.0), px(1200.0))),
            resizable: true,
            borderless_chrome: true,
            dark_mode,
        }
    }

    let _isolation = HostIsolationGuard::enter();
    let _ = default_create_config();
    noop_post_create(HWND::default());

    let src = [0u8, 0, 0, 0, 12, 34, 56, 255, 188, 188, 188, 128];
    let mut dst = [0u8; 12];
    linear_premul_rgba_to_srgb_premul_bgra(&src, &mut dst);
    assert_eq!(&dst[0..4], &[0, 0, 0, 0]);
    assert_eq!(&dst[4..8], &[56, 34, 12, 255]);
    assert_eq!(dst[11], 128);
    assert!(dst[8] <= dst[11] && dst[9] <= dst[11] && dst[10] <= dst[11]);
    assert!((dst[8] as i32 - 128).abs() <= 2);

    let mut bank = Win32CursorBank::default();
    let _ = bank.resolve(Cursor::Grab, ScaleFactor::ONE);
    assert_eq!(bank.retired_count(), 0);
    let _ = bank.resolve(Cursor::Grab, ScaleFactor::new(1.5));
    assert_eq!(bank.retired_count(), 3);
    bank.apply(Cursor::Grab, ScaleFactor::new(1.5));
    assert_eq!(bank.retired_count(), 0);

    let ev = create_event(false).expect("create event");
    let slot = EventHandleSlot::new(ev);
    slot.signal();
    slot.reset();
    slot.invalidate_and_close();
    slot.signal();
    slot.reset();
    slot.invalidate_and_close();

    let bridge = Win32SharedBridge::new(
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
        Arc::new(EventHandleSlot::empty()),
        Arc::new(EventHandleSlot::empty()),
    );
    bridge.update_refresh_rate(144.0);
    assert_eq!(bridge.refresh_rate_hz(), 144.0);
    bridge.update_refresh_rate(10.0);
    assert_eq!(bridge.refresh_rate_hz(), 60.0);
    bridge.update_refresh_rate(f64::NAN);
    assert_eq!(bridge.refresh_rate_hz(), 60.0);
    assert!(!bridge.has_pending_work(0));
    bridge.push_input(InputKind::PointerLeave);
    assert!(bridge.has_pending_work(0));
    let _ = bridge.drain_pending_inputs();
    assert!(bridge.has_pending_work(1));
    assert_eq!(resolve_monitor_refresh_rate(false, &[]), 60.0);

    let mut host = Win32Host::create(&test_cfg(true), false).expect("host wake test");
    let _ = host.drain_inputs();
    assert!(host.pump());

    let stale_loop = Win32EventLoop::new(Dispatcher::new()).expect("stale loop");
    let _ = stale_loop.close_event_raw();
    signal_wake_handle(stale_loop.wake_event_raw());
    stale_loop.reset_wake();
    let t_reset = Instant::now();
    stale_loop.wait_for_events(Some(25.0));
    assert!(t_reset.elapsed() >= Duration::from_millis(12));
    drop(stale_loop);

    let disp = host.dispatcher();
    let t_idle = Instant::now();
    host.wait_for_next_frame(false, 25.0);
    assert!(t_idle.elapsed() >= Duration::from_millis(12));

    disp.post(|| {});
    let t_pending = Instant::now();
    host.wait_for_next_frame(false, 200.0);
    assert!(t_pending.elapsed() < Duration::from_millis(50));
    assert!(host.pump());
    drop(host);

    std::thread::spawn(|| {
        let g1 = ComStaGuard::enter();
        assert!(g1.will_uninit());
        let g2 = ComStaGuard::enter();
        assert!(g2.will_uninit());
        let g3 = ComStaGuard::from_hresult(RPC_E_CHANGED_MODE);
        assert!(!g3.will_uninit());
        let g_ok = ComStaGuard::from_hresult(S_OK);
        assert!(g_ok.will_uninit());
        std::mem::forget(g_ok);
        let g_false = ComStaGuard::from_hresult(S_FALSE);
        assert!(g_false.will_uninit());
        std::mem::forget(g_false);
    })
    .join()
    .expect("com sta thread");

    let mut light_win =
        Win32Window::create_hidden(&test_cfg(false), Dispatcher::new()).expect("light window");
    let light_hwnd = light_win.hwnd();
    unsafe {
        let screen_dc = GetDC(Some(light_hwnd));
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, 16, 16);
        let old = SelectObject(mem_dc, bmp.into());
        assert_eq!(
            SendMessageW(
                light_hwnd,
                WM_ERASEBKGND,
                Some(WPARAM(mem_dc.0 as usize)),
                Some(LPARAM(0)),
            ),
            LRESULT(1)
        );
        assert_eq!(GetPixel(mem_dc, 4, 4).0, KYTRIX_CANVAS_LIGHT_BG_COLORREF);
        light_win.set_dark_mode(true);
        assert_eq!(
            SendMessageW(
                light_hwnd,
                WM_ERASEBKGND,
                Some(WPARAM(mem_dc.0 as usize)),
                Some(LPARAM(0)),
            ),
            LRESULT(1)
        );
        assert_eq!(GetPixel(mem_dc, 4, 4).0, KYTRIX_CANVAS_BG_COLORREF);
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(Some(light_hwnd), screen_dc);
    }
    drop(light_win);

    {
        RECORDED_SHOWS.lock().clear();
        let _show_guard = ShowWindowGuard(replace_show_window(record_show));
        let mut win =
            Win32Window::create_hidden(&test_cfg(true), Dispatcher::new()).expect("window");
        let hwnd = win.hwnd();
        win.minimize();
        assert!(!RECORDED_SHOWS.lock().is_empty());

        assert_eq!(
            unsafe { window_proc(hwnd, WM_NCCREATE, WPARAM(0), LPARAM(0)) },
            LRESULT(0)
        );
        assert_eq!(
            unsafe { window_proc(hwnd, WM_GETMINMAXINFO, WPARAM(0), LPARAM(0)) },
            LRESULT(0)
        );
        assert_eq!(
            unsafe { window_proc(hwnd, WM_DPICHANGED, WPARAM((120 << 16) | 120), LPARAM(0)) },
            LRESULT(0)
        );
        let send = |msg: u32, wp: WPARAM, lp: LPARAM| -> LRESULT {
            unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
        };
        let _ = send(WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));

        real_show_window(hwnd, SW_SHOWMINNOACTIVE);
        assert!(win.is_minimized());
        real_show_window(hwnd, SW_SHOWNOACTIVATE);
        assert!(!win.is_minimized());

        RECORDED_SHOWS.lock().clear();
        let _ = win.drain_inputs();
        let _ = send(
            WM_NCMOUSEMOVE,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(
            WM_NCLBUTTONDOWN,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(WM_NCMOUSELEAVE, WPARAM(0), LPARAM(0));
        let down_evs = win.drain_inputs();
        assert!(down_evs.iter().any(|e| matches!(
            e,
            InputKind::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(
            !down_evs
                .iter()
                .any(|e| matches!(e, InputKind::PointerLeave))
        );
        let _ = send(
            WM_NCLBUTTONUP,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let up_evs = win.drain_inputs();
        assert!(up_evs.iter().any(|e| matches!(
            e,
            InputKind::PointerUp {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(RECORDED_SHOWS.lock().is_empty());

        let _ = send(
            WM_NCLBUTTONDBLCLK,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(WM_LBUTTONUP, WPARAM(0), pack_pt(300, 12));
        let dbl_evs = win.drain_inputs();
        assert!(dbl_evs.iter().any(|e| matches!(
            e,
            InputKind::PointerDown {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(dbl_evs.iter().any(|e| matches!(
            e,
            InputKind::PointerUp {
                button: PointerButton::Primary,
                ..
            }
        )));
        assert!(RECORDED_SHOWS.lock().is_empty());

        let _ = send(
            WM_NCLBUTTONDOWN,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(WM_CAPTURECHANGED, WPARAM(0), LPARAM(0));
        unsafe {
            let _ = ReleaseCapture();
        }
        let cancel_evs = win.drain_inputs();
        assert!(
            cancel_evs
                .iter()
                .any(|e| matches!(e, InputKind::PointerCancel))
        );

        let _ = send(
            WM_NCMOUSEMOVE,
            WPARAM(HTMAXBUTTON as usize),
            pack_pt(300, 12),
        );
        let _ = send(WM_NCMOUSELEAVE, WPARAM(0), LPARAM(0));
        let leave_evs = win.drain_inputs();
        assert!(
            leave_evs
                .iter()
                .any(|e| matches!(e, InputKind::PointerLeave))
        );

        let _ = send(WM_MOUSEMOVE, WPARAM(0), pack_pt(12, 12));
        unsafe {
            let _ = SetActiveWindow(hwnd);
        }
        let _ = send(WM_SYSKEYDOWN, WPARAM(VK_F4.0 as usize), LPARAM(1 << 29));
        let _ = send(WM_SYSKEYUP, WPARAM(VK_F4.0 as usize), LPARAM(1 << 29));
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }
        assert!(win.close_requested());
        let close_evs = win.drain_inputs();
        assert!(
            close_evs
                .iter()
                .any(|e| matches!(e, InputKind::PointerMove { .. }))
        );
        assert!(
            close_evs
                .iter()
                .any(|e| matches!(e, InputKind::CloseRequested))
        );
    }

    {
        fn destroy_on_show(hwnd: HWND, _cmd: SHOW_WINDOW_CMD) {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
        let _show_guard = ShowWindowGuard(replace_show_window(destroy_on_show));
        let mut cmd_host =
            Win32Host::create(&test_cfg(true), false).expect("host cmd destroy test");
        let cmd_hwnd = cmd_host.hwnd();
        cmd_host.minimize();
        cmd_host.set_title("After Destroy");
        let deadline = Instant::now() + Duration::from_secs(2);
        while cmd_host.pump() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!unsafe { IsWindow(Some(cmd_hwnd)).as_bool() });
    }

    {
        fn record_and_apply_zoom(hwnd: HWND, cmd: SHOW_WINDOW_CMD) {
            RECORDED_SHOWS.lock().push((hwnd.0 as usize, cmd.0));
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                let next = if cmd == SW_MAXIMIZE {
                    style | WS_MAXIMIZE.0 as isize
                } else {
                    style & !(WS_MAXIMIZE.0 as isize)
                };
                let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, next);
            }
        }
        struct NcMaxDelegate {
            hwnd: HWND,
            max_node: Option<NodeId>,
            cmds: Rc<RefCell<Vec<HostCommand>>>,
            step: u8,
            client_pt: POINT,
            screen_pt: POINT,
        }
        impl WindowDelegate for NcMaxDelegate {
            fn mount(
                &mut self,
                window: &mut Window,
                _reactive: &mut ReactiveRuntime,
                _ctx: &RuntimeContext,
            ) {
                let root = window.root();
                let mut ctx = UiContext::new(window, Theme::from_config(ThemeConfig::default()));
                let max_btn = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(260.0), px(0.0))
                        .size(px(38.0), px(40.0)),
                    VisualStyle::default(),
                );
                let q = Rc::clone(&self.cmds);
                wire_click_handler(&mut ctx, max_btn, false, move || {
                    q.borrow_mut().push(HostCommand::ToggleMaximize);
                });
                self.max_node = Some(max_btn);
            }
            fn handle_input(
                &mut self,
                window: &mut Window,
                _reactive: &mut ReactiveRuntime,
                input: &InputKind,
            ) -> bool {
                window.handle_input(input).handled
            }
            fn tick(
                &mut self,
                window: &mut Window,
                _reactive: &mut ReactiveRuntime,
                _dt_s: f64,
            ) -> bool {
                let hwnd = self.hwnd;
                let send = |msg: u32, wp: usize, lp: LPARAM| unsafe {
                    SendMessageW(hwnd, msg, Some(WPARAM(wp)), Some(lp))
                };
                let max_btn = self.max_node.expect("max_btn");
                match self.step {
                    0 => {
                        self.step = 1;
                        true
                    }
                    1 => {
                        let r = window.snapped_device_rect(max_btn).expect("max rect");
                        let client_pt = POINT {
                            x: r[0] + r[2] / 2,
                            y: r[1] + r[3] / 2,
                        };
                        let mut screen_pt = client_pt;
                        let _ = unsafe { ClientToScreen(hwnd, &mut screen_pt) };
                        self.client_pt = client_pt;
                        self.screen_pt = screen_pt;
                        let screen_lp = pack_pt(screen_pt.x, screen_pt.y);
                        assert_eq!(send(WM_NCHITTEST, 0, screen_lp).0 as u32, HTMAXBUTTON);
                        RECORDED_SHOWS.lock().clear();
                        let _ = send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, screen_lp);
                        self.step = 2;
                        true
                    }
                    2 => {
                        assert_eq!(window.interaction().pressed_node, Some(max_btn));
                        assert!(RECORDED_SHOWS.lock().is_empty());
                        let client_lp = pack_pt(self.client_pt.x, self.client_pt.y);
                        let _ = send(WM_LBUTTONUP, 0, client_lp);
                        self.step = 3;
                        true
                    }
                    3 => {
                        self.step = 4;
                        true
                    }
                    4 => {
                        let _ = send(WM_NULL, 0, LPARAM(0));
                        assert_eq!(
                            RECORDED_SHOWS.lock().as_slice(),
                            &[(hwnd.0 as usize, SW_MAXIMIZE.0)]
                        );
                        assert!(unsafe { IsZoomed(hwnd).as_bool() });
                        RECORDED_SHOWS.lock().clear();
                        let screen_lp = pack_pt(self.screen_pt.x, self.screen_pt.y);
                        let _ = send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, screen_lp);
                        let _ = send(WM_NCLBUTTONUP, HTMAXBUTTON as usize, screen_lp);
                        self.step = 5;
                        true
                    }
                    5 => {
                        self.step = 6;
                        true
                    }
                    6 => {
                        let _ = send(WM_NULL, 0, LPARAM(0));
                        assert_eq!(
                            RECORDED_SHOWS.lock().as_slice(),
                            &[(hwnd.0 as usize, SW_RESTORE.0)]
                        );
                        assert!(!unsafe { IsZoomed(hwnd).as_bool() });
                        RECORDED_SHOWS.lock().clear();
                        let screen_lp = pack_pt(self.screen_pt.x, self.screen_pt.y);
                        let _ = send(WM_NCLBUTTONDOWN, HTMAXBUTTON as usize, screen_lp);
                        let _ = send(WM_MOUSEMOVE, 0, pack_pt(8, 8));
                        let _ = send(WM_LBUTTONUP, 0, pack_pt(8, 8));
                        self.step = 7;
                        true
                    }
                    _ => {
                        let _ = send(WM_NULL, 0, LPARAM(0));
                        assert!(RECORDED_SHOWS.lock().is_empty());
                        assert_eq!(window.interaction().pressed_node, None);
                        self.cmds.borrow_mut().push(HostCommand::CloseWindow);
                        false
                    }
                }
            }
            fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
                ChromeRegions {
                    titlebar_height: 40.0,
                    resize_border: 8.0,
                    maximize_button: self.max_node,
                    drag_nodes: Vec::new(),
                }
            }
            fn current_cursor(&self) -> Cursor {
                Cursor::Default
            }
            fn set_maximized(&mut self, _maximized: bool) {}
            fn drain_host_commands(&mut self) -> Vec<HostCommand> {
                std::mem::take(&mut *self.cmds.borrow_mut())
            }
            fn shutdown(&mut self) {}
        }

        let _show_guard = ShowWindowGuard(replace_show_window(record_and_apply_zoom));
        let cfg = test_cfg(true);
        let mut host = Win32Host::create(&cfg, false).expect("nc max host");
        let hwnd = host.hwnd();
        let dpr = host.scale_factor().value().max(1.0);
        let phys_w = (host.size().width.0 * dpr).round().max(1.0) as u32;
        let phys_h = (host.size().height.0 * dpr).round().max(1.0) as u32;
        let mut renderer = D3d12Renderer::new_headless(phys_w, phys_h, BackendMode::Software)
            .expect("nc max d3d12");
        let mut delegate = NcMaxDelegate {
            hwnd,
            max_node: None,
            cmds: Rc::new(RefCell::new(Vec::new())),
            step: 0,
            client_pt: POINT::default(),
            screen_pt: POINT::default(),
        };
        DesktopApp::run_with_host(&mut host, &mut renderer, &cfg, &mut delegate)
            .expect("nc max desktop run");
    }
}

#[cfg(target_os = "windows")]
fn atlas_uv(x: u16, y: u16, w: u16, h: u16, sz: u16) -> [f32; 4] {
    let s = sz as f32;
    [
        x as f32 / s,
        y as f32 / s,
        (x + w) as f32 / s,
        (y + h) as f32 / s,
    ]
}

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn verify_d3d12_device_and_presenter_hardening() {
    use std::{collections::VecDeque, sync::Arc};

    use windows::{
        Win32::{
            Foundation::{
                CloseHandle, DXGI_STATUS_OCCLUDED, E_FAIL, HWND, INVALID_HANDLE_VALUE, RECT,
                S_FALSE, S_OK,
            },
            Graphics::{
                Direct3D::ID3DBlob,
                Direct3D12::{
                    D3D_SHADER_MODEL_6_5, D3D_SHADER_MODEL_6_6, D3D12_RESOURCE_BINDING_TIER_2,
                    D3D12_RESOURCE_BINDING_TIER_3, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT, D3D12SerializeVersionedRootSignature,
                    ID3D12Device,
                },
                Dxgi::{
                    Common::DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_ERROR_DEVICE_REMOVED,
                    DXGI_ERROR_DEVICE_RESET,
                },
            },
            System::Threading::{CreateEventW, CreateSemaphoreW, SetEvent},
        },
        core::HRESULT,
    };

    use crate::{
        animation::MotionTable,
        platform::windows::window::Win32Window,
        render::{
            d3d12::{
                device::{
                    SharedD3d12Context, acquire_context_slot, acquire_shared_context,
                    check_sm66_and_tier3, create_context_with, create_context_with_ops,
                    enum_adapter_with_flag, enum_adapter_with_flag_ops, evict_shared_context,
                    find_first_hardware_adapter, open_d3d12_device_with, open_system_device_with,
                },
                memory::{
                    DescriptorTable, GpuMemoryTracker, TrackedResource, create_committed_texture2d,
                },
                pipeline::{
                    create_all_pipelines_with, create_universal_root_signature,
                    create_universal_root_signature_with,
                },
                renderer::D3d12Renderer,
                swapchain::{
                    D3d12Presenter, PresentAcquire, PresentStatus, SWAPCHAIN_BUFFER_COUNT,
                    SwapFrame, acquire_back_buffers_with, acquire_from_wait_result,
                    acquire_waitable_slot, checked_dirty_rect, classify_present_hr,
                    close_waitable_handle, drain_waitable_tokens, finish_dcomp_present_hr,
                    finish_present_hr, handle_present_status,
                },
            },
            types::{RenderDamage, RendererBackend},
        },
        runtime::types::{Dispatcher, WindowConfig},
        scene::{BackdropBlurItem, DisplayList},
        text::atlas::GlyphAtlas,
    };

    assert!(check_sm66_and_tier3(
        D3D_SHADER_MODEL_6_6,
        D3D12_RESOURCE_BINDING_TIER_3
    ));
    assert!(!check_sm66_and_tier3(
        D3D_SHADER_MODEL_6_5,
        D3D12_RESOURCE_BINDING_TIER_3
    ));
    assert!(!check_sm66_and_tier3(
        D3D_SHADER_MODEL_6_6,
        D3D12_RESOURCE_BINDING_TIER_2
    ));

    let mut enum_fn = |idx| match idx {
        0 => Ok((0u32, true)),
        1 => Ok((1u32, false)),
        2 => Ok((2u32, false)),
        _ => Err(()),
    };
    let found = find_first_hardware_adapter(&mut enum_fn, &mut |&id| (id == 2).then_some(id * 10));
    assert_eq!(found, Some(20));
    let exhausted = find_first_hardware_adapter(&mut enum_fn, &mut |_| None::<u32>);
    assert_eq!(exhausted, None);

    let ctx_ok = acquire_shared_context(BackendMode::Software).expect("warp ctx");
    assert!(enum_adapter_with_flag(&ctx_ok.factory, 999).is_err());
    for fail_at in 0..2u8 {
        assert!(
            enum_adapter_with_flag_ops(
                &mut || {
                    if fail_at == 0 {
                        Err(windows::core::Error::from_hresult(E_FAIL))
                    } else {
                        unsafe { ctx_ok.factory.EnumWarpAdapter() }
                    }
                },
                &mut |_| Err(windows::core::Error::from_hresult(E_FAIL)),
            )
            .is_err()
        );
    }
    assert!(
        open_system_device_with(&ctx_ok.factory, true, &mut |_| {
            Err(windows::core::Error::from_hresult(E_FAIL))
        })
        .is_err()
    );
    assert!(
        open_d3d12_device_with(&mut || Err(windows::core::Error::from_hresult(E_FAIL))).is_none()
    );
    assert!(open_d3d12_device_with(&mut || Ok(None)).is_none());

    let mut cache_slot = None;
    let mut mk_no_adapter = || Err(RenderError::NoAdapter);
    assert!(acquire_context_slot(&mut cache_slot, &mut |_| true, &mut mk_no_adapter).is_err());
    assert!(
        acquire_context_slot(&mut cache_slot, &mut |_| true, &mut || {
            Ok(Arc::clone(&ctx_ok))
        })
        .is_ok()
    );
    assert!(acquire_context_slot(&mut cache_slot, &mut |_| true, &mut mk_no_adapter).is_ok());
    assert!(
        acquire_context_slot(&mut cache_slot, &mut |_| false, &mut || {
            Ok(Arc::clone(&ctx_ok))
        })
        .is_ok()
    );
    evict_shared_context(&ctx_ok);
    let ctx_rebuilt = acquire_shared_context(BackendMode::Software).expect("warp ctx rebuilt");
    assert!(!Arc::ptr_eq(&ctx_ok, &ctx_rebuilt));

    let err_ctx = create_context_with(BackendMode::Hardware, &mut |_, _| {
        Err(RenderError::NoAdapter)
    });
    assert!(err_ctx.is_err());
    for fail_at in 0..2u8 {
        assert!(
            create_context_with_ops(
                BackendMode::Software,
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::DeviceInit("factory fail".into()))
                    } else {
                        Ok(ctx_rebuilt.factory.clone())
                    }
                },
                &mut |_, _| Ok((ctx_rebuilt.device.clone(), ctx_rebuilt.adapter_key)),
                &mut |_, _| Err(RenderError::DeviceInit("queue fail".into())),
            )
            .is_err()
        );
    }
    for fail_at in 0..2u8 {
        assert!(
            create_universal_root_signature_with(
                &mut |desc| {
                    if fail_at == 0 {
                        Err(RenderError::DeviceInit("ser fail".into()))
                    } else {
                        let mut blob: Option<ID3DBlob> = None;
                        unsafe { D3D12SerializeVersionedRootSignature(desc, &mut blob, None) }
                            .unwrap();
                        Ok(blob.unwrap())
                    }
                },
                &mut |_| Err(RenderError::DeviceInit("create rs fail".into())),
            )
            .is_err()
        );
    }
    let rs = create_universal_root_signature(&ctx_rebuilt.device).expect("root sig");
    assert!(
        create_all_pipelines_with(&rs, &mut |_| {
            Err(RenderError::DeviceInit("pso fail".into()))
        })
        .is_err()
    );

    assert!(classify_present_hr(S_OK) == PresentStatus::Presented);
    assert!(classify_present_hr(S_FALSE) == PresentStatus::Presented);
    assert!(classify_present_hr(DXGI_STATUS_OCCLUDED) == PresentStatus::Occluded);
    assert!(classify_present_hr(DXGI_ERROR_DEVICE_REMOVED) == PresentStatus::DeviceLost);
    assert!(classify_present_hr(DXGI_ERROR_DEVICE_RESET) == PresentStatus::DeviceLost);
    assert!(classify_present_hr(E_FAIL) == PresentStatus::Error(E_FAIL));
    assert!(handle_present_status(PresentStatus::Presented).unwrap());
    assert!(!handle_present_status(PresentStatus::Occluded).unwrap());
    assert!(handle_present_status(PresentStatus::DeviceLost).is_err());
    assert!(handle_present_status(PresentStatus::Error(HRESULT(-1))).is_err());

    let mut wn = false;
    assert!(finish_present_hr(&mut wn, S_OK).unwrap());
    assert!(wn);
    assert!(!finish_present_hr(&mut wn, DXGI_STATUS_OCCLUDED).unwrap());
    assert!(!wn);
    assert!(finish_present_hr(&mut wn, DXGI_ERROR_DEVICE_REMOVED).is_err());

    let committed = std::cell::Cell::new(0u32);
    let mut pending = true;
    let mut bump_commit = || committed.set(committed.get() + 1);
    assert!(finish_dcomp_present_hr(&mut wn, &mut pending, S_OK, &mut bump_commit).unwrap());
    assert!(wn);
    assert_eq!(committed.get(), 1);
    assert!(!pending);
    pending = true;
    assert!(
        !finish_dcomp_present_hr(
            &mut wn,
            &mut pending,
            DXGI_STATUS_OCCLUDED,
            &mut bump_commit
        )
        .unwrap()
    );
    assert!(!wn);
    assert_eq!(committed.get(), 1);
    assert!(pending);
    assert!(
        finish_dcomp_present_hr(
            &mut wn,
            &mut pending,
            DXGI_ERROR_DEVICE_REMOVED,
            &mut bump_commit
        )
        .is_err()
    );
    assert_eq!(committed.get(), 1);

    close_waitable_handle(INVALID_HANDLE_VALUE);
    let mut wait_flag = true;
    assert!(acquire_waitable_slot(
        &mut wait_flag,
        INVALID_HANDLE_VALUE,
        0
    ));
    let ev = unsafe { CreateEventW(None, true, false, None) }.expect("manual event");
    assert!(!acquire_waitable_slot(&mut wait_flag, ev, 0));
    assert!(wait_flag);
    unsafe {
        let _ = SetEvent(ev);
    }
    assert!(acquire_waitable_slot(&mut wait_flag, ev, 100));
    assert!(!wait_flag);
    assert!(acquire_waitable_slot(&mut wait_flag, ev, 0));
    unsafe {
        let _ = CloseHandle(ev);
    }

    let mut pend_invalid = 2u32;
    assert_eq!(
        drain_waitable_tokens(INVALID_HANDLE_VALUE, &mut pend_invalid),
        0
    );
    assert_eq!(pend_invalid, 0);
    let sem = unsafe { CreateSemaphoreW(None, 2, 2, None) }.expect("sem");
    let mut pend = 3u32;
    assert_eq!(drain_waitable_tokens(sem, &mut pend), 2);
    assert_eq!(pend, 1);
    unsafe {
        let _ = CloseHandle(sem);
    }

    assert_eq!(checked_dirty_rect(None, (100, 100)), None);
    assert_eq!(
        checked_dirty_rect(Some([0, 0, 10, 10]), (u32::MAX, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([u32::MAX, 0, 10, 10]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([10, 10, u32::MAX, 10]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([120, 10, 10, 10]), (100, 100)),
        None
    );
    assert_eq!(
        checked_dirty_rect(Some([50, 50, 80, 80]), (100, 100)),
        Some(RECT {
            left: 50,
            top: 50,
            right: 100,
            bottom: 100,
        })
    );

    let mut desc_ok = DescriptorTable::new(&ctx_rebuilt.device).expect("desc");
    let tracker_sw = Arc::new(GpuMemoryTracker::default());
    let slots = [0u32; SWAPCHAIN_BUFFER_COUNT];
    assert!(
        acquire_back_buffers_with(
            &ctx_rebuilt.device,
            &tracker_sw,
            &desc_ok,
            &slots,
            &mut |_| Err(RenderError::Surface("get buffer fail".into())),
        )
        .is_err()
    );
    let sf_tex = create_committed_texture2d(
        &ctx_rebuilt.device,
        &tracker_sw,
        4,
        4,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_PRESENT,
        None,
    )
    .expect("sf tex");
    let sf_slot = desc_ok.alloc_rtv().expect("sf rtv");
    let mut mk_sf = || SwapFrame {
        resource: sf_tex.resource.clone(),
        rtv: desc_ok.rtv_cpu(sf_slot),
        back_buffer_index: 0,
        cap: (4, 4),
    };
    assert_eq!(
        std::mem::discriminant(&acquire_from_wait_result(false, &mut mk_sf)),
        std::mem::discriminant(&PresentAcquire::Skip)
    );
    assert_ne!(
        std::mem::discriminant(&acquire_from_wait_result(true, &mut mk_sf)),
        std::mem::discriminant(&PresentAcquire::Skip)
    );

    struct MockPresenter {
        tex: TrackedResource,
        rtv_slot: u32,
        active: (u32, u32),
        cap: (u32, u32),
        acquire_actions: VecDeque<u8>,
        present_results: VecDeque<Result<bool, RenderError>>,
        dirty_seen: Arc<std::sync::Mutex<Vec<Option<[u32; 4]>>>>,
        modal_seen: Vec<bool>,
        trimmed: bool,
        supports_dirty: bool,
        fail_resize: bool,
        fail_trim: bool,
    }

    impl D3d12Presenter for MockPresenter {
        fn active_dimensions(&self) -> (u32, u32) {
            self.active
        }
        fn capacity_dimensions(&self) -> (u32, u32) {
            self.cap
        }
        fn buffer_count(&self) -> usize {
            1
        }
        fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
            (width, height) != self.cap
        }
        fn set_in_modal_loop(&mut self, in_modal: bool) {
            self.modal_seen.push(in_modal);
        }
        fn resize(
            &mut self,
            _device: &ID3D12Device,
            _descriptors: &DescriptorTable,
            width: u32,
            height: u32,
        ) -> Result<bool, RenderError> {
            if self.fail_resize {
                return Err(RenderError::Surface("mock resize fail".into()));
            }
            self.active = (width.max(1), height.max(1));
            Ok(true)
        }
        fn trim_capacity(
            &mut self,
            _device: &ID3D12Device,
            _descriptors: &DescriptorTable,
        ) -> Result<bool, RenderError> {
            if self.fail_trim {
                return Err(RenderError::Surface("mock trim fail".into()));
            }
            self.trimmed = true;
            Ok(true)
        }
        fn acquire(&mut self, descriptors: &DescriptorTable) -> PresentAcquire {
            match self.acquire_actions.pop_front().unwrap_or(0) {
                0 => PresentAcquire::Ready(SwapFrame {
                    resource: self.tex.resource.clone(),
                    rtv: descriptors.rtv_cpu(self.rtv_slot),
                    back_buffer_index: 0,
                    cap: self.cap,
                }),
                1 => PresentAcquire::Skip,
                _ => PresentAcquire::DeviceLost("mock lost".into()),
            }
        }
        fn present(&mut self, dirty_rect: Option<[u32; 4]>) -> Result<bool, RenderError> {
            self.dirty_seen.lock().unwrap().push(dirty_rect);
            self.present_results.pop_front().unwrap_or(Ok(true))
        }
        fn supports_dirty_rect_present(&self) -> bool {
            self.supports_dirty
        }
        fn swapchain_recreate_count(&self) -> u64 {
            0
        }
        fn resize_buffers_count(&self) -> u64 {
            0
        }
        fn dirty_present_count(&self) -> u64 {
            0
        }
        fn current_max_latency(&self) -> u32 {
            1
        }
    }

    let mut r = D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
        let tex = create_committed_texture2d(
            &ctx.device,
            tracker,
            64,
            64,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PRESENT,
            None,
        )
        .expect("mock tex");
        let rtv_slot = desc.alloc_rtv().expect("mock rtv");
        desc.write_rtv(
            &ctx.device,
            rtv_slot,
            &tex.resource,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        );
        Ok(Box::new(MockPresenter {
            tex,
            rtv_slot,
            active: (64, 64),
            cap: (64, 64),
            acquire_actions: VecDeque::from([1, 0, 0, 0, 0, 2]),
            present_results: VecDeque::from([
                Ok(false),
                Ok(true),
                Err(RenderError::Surface("mock present fail".into())),
            ]),
            dirty_seen: Arc::new(std::sync::Mutex::new(Vec::new())),
            modal_seen: Vec::new(),
            trimmed: false,
            supports_dirty: true,
            fail_resize: false,
            fail_trim: false,
        }))
    })
    .expect("mock presenter renderer");
    let _ = (
        r.surface_capacity_dimensions(),
        r.swapchain_recreate_count(),
        r.resize_buffers_count(),
        r.dirty_present_count(),
        r.current_max_latency(),
    );
    let mut mk_none = |_: &Arc<SharedD3d12Context>,
                       _: &Arc<GpuMemoryTracker>,
                       _: &mut DescriptorTable| { Ok((None, None)) };
    assert!(D3d12Renderer::build_with_context(Err(RenderError::NoAdapter), &mut mk_none).is_err());
    assert!(
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |_, _, _| {
            Err(RenderError::Surface("mock init fail".into()))
        })
        .is_err()
    );
    let ctx_sw = acquire_shared_context(BackendMode::Software).expect("sw ctx");
    let mut missing_off =
        D3d12Renderer::build_with_context(Ok(ctx_sw), &mut mk_none).expect("missing offscreen");
    let mut atlas = GlyphAtlas::default();
    let mot = MotionTable::default();
    let mut dl = DisplayList::default();
    dl.reset([64, 64], Color::hex(0x18181C));
    assert!(missing_off.render_frame(&dl, &mot, &mut atlas).is_err());
    assert!(missing_off.readback().is_err());

    assert!(r.readback().is_err());
    assert!(r.readback_full_target().is_err());
    r.set_in_modal_loop(true);
    r.resize_surface(128, 128).unwrap();
    r.trim_idle_resources().unwrap();

    r.set_frame_damage(RenderDamage::Partial([4, 4, 16, 16]));
    assert!(r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    r.set_frame_damage(RenderDamage::Empty);
    assert!(r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    r.set_frame_damage(RenderDamage::Partial([24, 24, 16, 16]));
    assert!(!r.render_frame(&dl, &mot, &mut atlas).unwrap().skipped);
    r.set_frame_damage(RenderDamage::Empty);
    let empty_mock = r.render_frame(&dl, &mot, &mut atlas).unwrap();
    assert!(!empty_mock.skipped);
    assert_eq!(empty_mock.draw_calls, 0);
    assert!(r.render_frame(&dl, &mot, &mut atlas).is_err());
    assert!(r.render_frame(&dl, &mot, &mut atlas).is_err());

    let mut r_discard =
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
            let tex = create_committed_texture2d(
                &ctx.device,
                tracker,
                64,
                64,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
                None,
            )
            .expect("mock tex");
            let rtv_slot = desc.alloc_rtv().expect("mock rtv");
            desc.write_rtv(
                &ctx.device,
                rtv_slot,
                &tex.resource,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            );
            Ok(Box::new(MockPresenter {
                tex,
                rtv_slot,
                active: (64, 64),
                cap: (64, 64),
                acquire_actions: VecDeque::new(),
                present_results: VecDeque::new(),
                dirty_seen: Arc::new(std::sync::Mutex::new(Vec::new())),
                modal_seen: Vec::new(),
                trimmed: false,
                supports_dirty: false,
                fail_resize: true,
                fail_trim: true,
            }))
        })
        .expect("discard mock");
    r_discard.render_frame(&dl, &mot, &mut atlas).unwrap();
    r_discard.set_frame_damage(RenderDamage::Partial([8, 8, 12, 12]));
    r_discard.render_frame(&dl, &mot, &mut atlas).unwrap();
    assert_eq!(r_discard.full_render_frames(), 2);
    assert_eq!(r_discard.partial_scissor_frames(), 0);
    assert!(r_discard.resize_surface(128, 128).is_err());
    assert!(r_discard.trim_idle_resources().is_err());

    let mut r_bd_skip =
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
            let tex = create_committed_texture2d(
                &ctx.device,
                tracker,
                64,
                64,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
                None,
            )
            .expect("mock tex");
            let rtv_slot = desc.alloc_rtv().expect("mock rtv");
            desc.write_rtv(
                &ctx.device,
                rtv_slot,
                &tex.resource,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            );
            Ok(Box::new(MockPresenter {
                tex,
                rtv_slot,
                active: (64, 64),
                cap: (64, 64),
                acquire_actions: VecDeque::from([0, 1, 0]),
                present_results: VecDeque::from([Ok(true), Ok(true)]),
                dirty_seen: Arc::new(std::sync::Mutex::new(Vec::new())),
                modal_seen: Vec::new(),
                trimmed: false,
                supports_dirty: true,
                fail_resize: false,
                fail_trim: false,
            }))
        })
        .expect("bd skip mock");
    r_bd_skip.render_frame(&dl, &mot, &mut atlas).unwrap();
    r_bd_skip.set_frame_damage(RenderDamage::Partial([10, 10, 10, 10]));
    assert!(
        r_bd_skip
            .render_frame(&dl, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    let mut dl_bd_mock = DisplayList::default();
    dl_bd_mock.reset([64, 64], Color::hex(0x18181C));
    dl_bd_mock.emit_backdrop_blur(BackdropBlurItem {
        rect: [0.0, 0.0, 64.0, 64.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    r_bd_skip.set_frame_damage(RenderDamage::Empty);
    assert!(
        !r_bd_skip
            .render_frame(&dl_bd_mock, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    assert_eq!(r_bd_skip.partial_scissor_frames(), 0);

    let dirty_log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let dirty_log_ref = Arc::clone(&dirty_log);
    let mut r_bd_partial =
        D3d12Renderer::new_with_presenter(BackendMode::Auto, &mut |ctx, tracker, desc| {
            let tex = create_committed_texture2d(
                &ctx.device,
                tracker,
                128,
                128,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
                None,
            )
            .expect("mock tex");
            let rtv_slot = desc.alloc_rtv().expect("mock rtv");
            desc.write_rtv(
                &ctx.device,
                rtv_slot,
                &tex.resource,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            );
            Ok(Box::new(MockPresenter {
                tex,
                rtv_slot,
                active: (128, 128),
                cap: (128, 128),
                acquire_actions: VecDeque::from([0, 1, 0, 1, 0]),
                present_results: VecDeque::from([Ok(true), Ok(true), Ok(true)]),
                dirty_seen: Arc::clone(&dirty_log_ref),
                modal_seen: Vec::new(),
                trimmed: false,
                supports_dirty: true,
                fail_resize: false,
                fail_trim: false,
            }))
        })
        .expect("bd partial mock");
    let mut dl_128 = DisplayList::default();
    dl_128.reset([128, 128], Color::hex(0x18181C));
    let mut dl_bd_partial = DisplayList::default();
    dl_bd_partial.reset([128, 128], Color::hex(0x18181C));
    dl_bd_partial.emit_backdrop_blur(BackdropBlurItem {
        rect: [16.0, 16.0, 40.0, 40.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    r_bd_partial
        .render_frame(&dl_bd_partial, &mot, &mut atlas)
        .unwrap();
    r_bd_partial.set_frame_damage(RenderDamage::Partial([20, 20, 8, 8]));
    assert!(
        r_bd_partial
            .render_frame(&dl_bd_partial, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    r_bd_partial.set_frame_damage(RenderDamage::Empty);
    assert!(
        !r_bd_partial
            .render_frame(&dl_bd_partial, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    r_bd_partial.set_frame_damage(RenderDamage::Partial([24, 24, 8, 8]));
    assert!(
        r_bd_partial
            .render_frame(&dl_128, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    r_bd_partial.set_frame_damage(RenderDamage::Empty);
    assert!(
        !r_bd_partial
            .render_frame(&dl_bd_partial, &mot, &mut atlas)
            .unwrap()
            .skipped
    );
    assert_eq!(r_bd_partial.partial_scissor_frames(), 2);
    assert_eq!(
        *dirty_log.lock().unwrap(),
        vec![None, Some([0, 0, 76, 76]), Some([0, 0, 76, 76])]
    );

    let _isolation = HostIsolationGuard::enter();
    assert!(
        D3d12Renderer::new_for_win32_window(
            HWND::default(),
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
            BackendMode::Auto,
        )
        .is_err()
    );

    let cfg = WindowConfig {
        title: String::from("D3D12TracksTest"),
        size: LogicalSize::new(px(320.0), px(200.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let win_b = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hwnd track b");
    let mut dc = D3d12Renderer::new_for_win32_window(
        win_b.hwnd(),
        cfg.size,
        ScaleFactor::ONE,
        BackendMode::Auto,
    )
    .expect("dcomp renderer");
    let initial_bytes = dc.committed_gpu_bytes();
    assert!(dc.surface_capacity_dimensions().is_some());
    assert!(initial_bytes > 0);
    assert_eq!(dc.current_max_latency(), 1);
    dc.set_in_modal_loop(false);
    dc.set_in_modal_loop(true);
    assert_eq!(dc.current_max_latency(), 2);
    dc.set_in_modal_loop(false);
    assert_eq!(dc.current_max_latency(), 1);
    let mut dl_b = DisplayList::default();
    dl_b.reset([320, 200], Color::hex(0x18181C));
    for gen_i in 1..=5u64 {
        dl_b.generation = gen_i;
        if gen_i >= 4 {
            dc.set_frame_damage(RenderDamage::Partial([10, 10, 40, 20]));
        }
        let _ = dc
            .render_frame(&dl_b, &mot, &mut atlas)
            .expect("render track b");
    }
    assert!(dc.dirty_present_count() >= 1);
    dc.resize_surface(1600, 1100).unwrap();
    dc.resize_surface(1600, 1100).unwrap();
    dl_b.reset([1600, 1100], Color::hex(0x18181C));
    dl_b.generation = 6;
    let _ = dc
        .render_frame(&dl_b, &mot, &mut atlas)
        .expect("render after dcomp resize");
    assert!(dc.resize_buffers_count() >= 1);
    assert!(dc.committed_gpu_bytes() > initial_bytes);
    dc.resize_surface(320, 200).unwrap();
    dc.trim_idle_resources().unwrap();
    dc.trim_idle_resources().unwrap();
    assert_eq!(dc.swapchain_recreate_count(), 0);
}

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn verify_d3d12_memory_and_pipeline_hardening() {
    use std::sync::Arc;

    use windows::Win32::{
        Graphics::{
            Direct3D12::{
                D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_TYPE_DEFAULT,
                D3D12_QUERY_HEAP_DESC, D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                D3D12_RESOURCE_STATE_COMMON, ID3D12QueryHeap, ID3D12Resource,
            },
            Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        },
        System::Threading::CreateEventW,
    };

    use crate::render::{
        capacity::surface_err,
        d3d12::{
            device::acquire_shared_context,
            memory::{
                DescriptorTable, FrameRing, FrameUploadArena, GpuMemoryTracker,
                PERSISTENT_SRV_CAPACITY, RTV_CAPACITY, TRANSIENT_SRV_PER_FRAME, TrackedResource,
                begin_frame_reset_with, checked_rgba8_upload_layout, create_committed_buffer,
                map_write_only_with, require_com, submit_cmd_list_with,
            },
        },
    };

    let ctx = acquire_shared_context(BackendMode::Software).expect("warp context");
    assert_eq!(ctx.backend_label, "D3D12(WARP)");
    let tracker = Arc::new(GpuMemoryTracker::default());
    assert!(
        create_committed_buffer(
            &ctx.device,
            &tracker,
            u64::MAX,
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_COMMON,
        )
        .is_err()
    );
    assert!(require_com::<ID3D12Resource>(None, "missing").is_err());
    assert!(map_write_only_with(&mut |_| Err(RenderError::Surface("map fail".into()))).is_err());

    assert!(checked_rgba8_upload_layout(0, 4, 0).is_err());
    assert!(checked_rgba8_upload_layout(4, 0, 0).is_err());
    assert!(checked_rgba8_upload_layout(u32::MAX, 1, 0).is_err());
    assert!(checked_rgba8_upload_layout(1_000_000_000, u32::MAX, 0).is_err());
    assert!(checked_rgba8_upload_layout(16385, 1, 16385 * 4).is_err());
    assert!(checked_rgba8_upload_layout(2, 2, 4).is_err());
    assert!(checked_rgba8_upload_layout(u32::MAX, 4, 0).is_err());
    assert!(checked_rgba8_upload_layout(2, 2, 16).is_ok());

    let mut arena = FrameUploadArena::new(&ctx.device, &tracker, 256).expect("arena");
    let mut retired: Vec<TrackedResource> = Vec::new();
    let big = vec![42u8; 3 * 1024 * 1024];
    let (_, off0) = arena
        .write_bytes(&ctx.device, &tracker, &mut retired, 16, &big)
        .expect("big write");
    assert_eq!(off0, 0);
    assert_eq!(retired.len(), 1);
    let (_, off_empty) = arena
        .write_bytes(&ctx.device, &tracker, &mut retired, 16, &[])
        .expect("empty write");
    assert!(off_empty >= big.len() as u64);
    assert!(
        arena
            .alloc_rgba8_upload(
                &ctx.device,
                &tracker,
                &mut retired,
                2,
                2,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                &[0u8; 4],
            )
            .is_err()
    );
    assert!(
        arena
            .alloc_rgba8_upload(
                &ctx.device,
                &tracker,
                &mut retired,
                2,
                2,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                &[0u8; 16],
            )
            .is_ok()
    );
    arena.reset();
    retired.clear();

    for fail_at in 0..2u8 {
        assert!(
            DescriptorTable::new_with(
                &ctx.device,
                &mut |d| {
                    if fail_at == 0 {
                        Err(RenderError::Surface("srv heap fail".into()))
                    } else {
                        unsafe { ctx.device.CreateDescriptorHeap(d) }.map_err(surface_err)
                    }
                },
                &mut |_| Err(RenderError::Surface("rtv heap fail".into())),
            )
            .is_err()
        );
    }

    let mut desc = DescriptorTable::new(&ctx.device).expect("desc table");
    let s0 = desc.alloc_persistent_srv(0).unwrap();
    desc.defer_free_persistent_srv(s0, 0);
    desc.recycle_retired_srvs(0);
    assert_eq!(desc.alloc_persistent_srv(0).unwrap(), s0);
    desc.defer_free_persistent_srv(s0, 5);
    assert_ne!(desc.alloc_persistent_srv(4).unwrap(), s0);
    desc.recycle_retired_srvs(4);
    desc.recycle_retired_srvs(5);
    assert_eq!(desc.alloc_persistent_srv(5).unwrap(), s0);
    for _ in 2..PERSISTENT_SRV_CAPACITY {
        let _ = desc.alloc_persistent_srv(5).unwrap();
    }
    assert!(desc.alloc_persistent_srv(5).is_err());
    desc.defer_free_persistent_srv(s0, 10);
    assert!(desc.alloc_persistent_srv(9).is_err());
    assert_eq!(desc.alloc_persistent_srv(10).unwrap(), s0);

    let r0 = desc.alloc_rtv().unwrap();
    desc.free_rtv(r0);
    assert_eq!(desc.alloc_rtv().unwrap(), r0);
    for _ in 1..RTV_CAPACITY {
        let _ = desc.alloc_rtv().unwrap();
    }
    assert!(desc.alloc_rtv().is_err());

    let t0 = desc.alloc_transient_srv(0).unwrap();
    for _ in 1..TRANSIENT_SRV_PER_FRAME {
        let _ = desc.alloc_transient_srv(0).unwrap();
    }
    assert!(desc.alloc_transient_srv(0).is_err());
    desc.reset_transient_srv(0);
    assert_eq!(desc.alloc_transient_srv(0).unwrap(), t0);

    for fail_at in 0..6u8 {
        assert!(
            FrameRing::new_with(
                &ctx.device,
                &tracker,
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::Surface("alloc fail".into()))
                    } else {
                        unsafe {
                            ctx.device
                                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                        }
                        .map_err(surface_err)
                    }
                },
                &mut |a| {
                    if fail_at == 1 {
                        Err(RenderError::Surface("cmd fail".into()))
                    } else {
                        unsafe {
                            ctx.device
                                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, a, None)
                        }
                        .map_err(surface_err)
                    }
                },
                &mut || {
                    if fail_at == 2 {
                        Err(RenderError::Surface("fence fail".into()))
                    } else {
                        unsafe { ctx.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
                            .map_err(surface_err)
                    }
                },
                &mut || {
                    if fail_at == 3 {
                        Err(RenderError::Surface("event fail".into()))
                    } else {
                        unsafe { CreateEventW(None, false, false, None) }.map_err(surface_err)
                    }
                },
                &mut || {
                    if fail_at == 4 {
                        Err(RenderError::Surface("qh fail".into()))
                    } else {
                        let qd = D3D12_QUERY_HEAP_DESC {
                            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                            Count: 4,
                            NodeMask: 0,
                        };
                        let mut qh: Option<ID3D12QueryHeap> = None;
                        unsafe { ctx.device.CreateQueryHeap(&qd, &mut qh) }.expect("qh");
                        require_com(qh, "query heap")
                    }
                },
                &mut || Err(RenderError::Surface("qrb fail".into())),
            )
            .is_err()
        );
    }

    for fail_at in 0..2u8 {
        assert!(
            begin_frame_reset_with(
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::Surface("reset alloc fail".into()))
                    } else {
                        Ok(())
                    }
                },
                &mut || Err(RenderError::Surface("reset cmd fail".into())),
            )
            .is_err()
        );
        assert!(
            submit_cmd_list_with(
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::Surface("close fail".into()))
                    } else {
                        Ok(())
                    }
                },
                &mut || Err(RenderError::Surface("signal fail".into())),
            )
            .is_err()
        );
    }
}

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn verify_d3d12_visual_and_damage_hardening() {
    use std::{collections::VecDeque, sync::Arc};

    use bytes::Bytes;
    use windows::Win32::Graphics::{
        Direct3D12::{D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT},
        Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    };

    use crate::{
        animation::{Easing, MotionTable, PropertyKind, RepeatMode, TransitionCurve},
        chart::{GpuChartGlow, GpuChartVertex, TessellatedChart},
        math::{Affine2D, Vec2},
        render::{
            d3d12::{
                device::acquire_shared_context,
                memory::{
                    DescriptorTable, FrameRing, GpuMemoryTracker, create_committed_texture2d,
                    transition_resource,
                },
                renderer::{D3d12Renderer, backdrop_world_rect, expand_rect_over_backdrops},
            },
            types::{RenderDamage, RendererBackend},
        },
        resources::{DecodedImage, ResourceId},
        scene::{
            BackdropBlurItem, ChartDrawItem, DisplayList, EffectQuad, GpuAmbientBackdrop,
            GpuClipEntry, RenderBatch, TexQuad, TexSource,
        },
        style::{LayoutStyle, VisualStyle},
        text::atlas::{AtlasKind, GlyphAtlas},
        theme::blend_over,
    };

    for mode in [
        BackendMode::Auto,
        BackendMode::Hardware,
        BackendMode::Software,
    ] {
        let mut hr = D3d12Renderer::new_headless(128, 128, mode).expect("headless d3d12");
        assert!(hr.backend_name().starts_with("D3D12("));
        assert_eq!(hr.command_allocator_count(), 2);
        assert_eq!(hr.swapchain_recreate_count(), 0);
        assert_eq!(hr.resize_buffers_count(), 0);
        assert_eq!(hr.dirty_present_count(), 0);
        assert_eq!(hr.current_max_latency(), 1);
        assert!(hr.surface_capacity_dimensions().is_none());
        assert!(hr.committed_gpu_bytes() > 0);
        assert!(hr.gpu_resource_alloc_count() > 0);

        let mut atlas = GlyphAtlas::new(64, 4);
        let g_mask = atlas
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
            .unwrap();
        let g_color = atlas
            .alloc_upload(AtlasKind::Color, 4, 4, 0, 0, &[128u8; 64])
            .unwrap();

        let mut dl = DisplayList::default();
        dl.reset([128, 128], Color::hex(0x18181C));
        dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
        dl.clips.push(GpuClipEntry {
            rect: [0.0, 0.0, 128.0, 128.0],
            radii: [4.0; 4],
            parent: 0,
            motion_id: 0,
            pad: [0; 2],
        });
        let q_solid = EffectQuad {
            rect: [8.0, 8.0, 32.0, 32.0],
            radii: [4.0; 4],
            fills: [Color::hex(0xEF4444).to_premul_linear(), [0.0; 4]],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [0, 1, 0, 0, 0, 0],
        };
        let q_fx = EffectQuad {
            rect: [48.0, 8.0, 32.0, 32.0],
            radii: [6.0; 4],
            fills: [
                Color::hex(0x22C55E).to_premul_linear(),
                Color::hex(0x3B82F6).to_premul_linear(),
            ],
            border_shadow: [
                Color::WHITE.to_premul_linear(),
                Color::rgba8(0, 0, 0, 160).to_premul_linear(),
            ],
            metrics: [2.0, 4.0, 1.0, 0.0, 1.0, 2.0],
            meta: [1, 1, 0, 1, 0, 0],
        };
        let q_rad = EffectQuad {
            rect: [88.0, 8.0, 32.0, 32.0],
            radii: [6.0; 4],
            fills: [
                Color::hex(0xF59E0B).to_premul_linear(),
                Color::hex(0x1E293B).to_premul_linear(),
            ],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [3, 0, 0, 1, 0, 0],
        };
        dl.emit_quad(q_solid);
        dl.emit_quad(q_fx);
        dl.emit_quad(q_rad);

        let img_ok = Arc::new(DecodedImage::from_srgb_rgba8(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
            ],
        ));
        let img_bad = Arc::new(DecodedImage {
            width: 0,
            height: 0,
            pixels: Bytes::new(),
        });
        let img0 = dl.images.len() as u32;
        dl.images.push((ResourceId(100), img_ok));
        let img1 = dl.images.len() as u32;
        dl.images.push((ResourceId(101), img_bad));
        dl.emit_tex_quad(
            TexQuad {
                rect: [8.0, 50.0, 12.0, 12.0],
                uv: atlas_uv(g_mask.x, g_mask.y, g_mask.width, g_mask.height, 64),
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, 0, 0],
            },
            TexSource::Atlas(g_mask.page),
        );
        dl.emit_tex_quad(
            TexQuad {
                rect: [24.0, 50.0, 12.0, 12.0],
                uv: atlas_uv(g_color.x, g_color.y, g_color.width, g_color.height, 64),
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, 1, 0],
            },
            TexSource::Atlas(g_color.page),
        );
        dl.emit_tex_quad(
            TexQuad {
                rect: [40.0, 50.0, 16.0, 16.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: Color::WHITE.to_premul_linear(),
                radii: [4.0; 4],
                meta: [0, 0, 2, 0],
            },
            TexSource::Image(img0),
        );
        dl.emit_tex_quad(
            TexQuad {
                rect: [60.0, 50.0, 16.0, 16.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, 2, 0],
            },
            TexSource::Image(img1),
        );
        dl.emit_tex_quad(
            TexQuad {
                rect: [80.0, 50.0, 8.0, 8.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, 0, 0],
            },
            TexSource::Atlas(99),
        );

        let mut tess = TessellatedChart::default();
        tess.vertices.extend_from_slice(&[
            GpuChartVertex {
                pos: [10.0, 76.0],
                color: Color::hex(0x38BDF8).to_premul_linear(),
                aa_coord: 0.0,
                aa_feather: 0.25,
            },
            GpuChartVertex {
                pos: [40.0, 76.0],
                color: Color::hex(0x38BDF8).to_premul_linear(),
                aa_coord: 0.0,
                aa_feather: 0.25,
            },
            GpuChartVertex {
                pos: [25.0, 100.0],
                color: Color::hex(0x38BDF8).to_premul_linear(),
                aa_coord: 0.0,
                aa_feather: 0.25,
            },
        ]);
        tess.indices.extend_from_slice(&[0, 1, 2]);
        dl.emit_chart(ChartDrawItem {
            tess: Arc::new(tess),
            clip_id: 1,
            motion_id: 0,
        });
        for kind in 0..4u32 {
            dl.emit_chart_glow(GpuChartGlow {
                bounds: [
                    50.0 + kind as f32 * 16.0,
                    76.0,
                    66.0 + kind as f32 * 16.0,
                    96.0,
                ],
                color: Color::hex(0x22C55E).to_premul_linear(),
                geom_a: [
                    54.0 + kind as f32 * 16.0,
                    80.0,
                    62.0 + kind as f32 * 16.0,
                    92.0,
                ],
                geom_b: [58.0 + kind as f32 * 16.0, 77.0, 95.0, 1.5],
                geom_c: [1.0, 1.0, 0.0, 0.0],
                falloff: [2.0, 6.0, 0.45, 0.25],
                kind,
                clip_id: 1,
                motion_id: 0,
                max_r: 8.0,
            });
        }

        let mut motion = MotionTable::default();
        let mut app = App::new();
        let wid = app.create_window(
            "m",
            LogicalSize::new(px(128.0), px(128.0)),
            ScaleFactor::ONE,
        );
        let root = app.window(wid).unwrap().root();
        let n_zero = app
            .window_mut(wid)
            .unwrap()
            .create_box(root, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        let (zero_slot, _, _) = motion.bind_node_full(
            n_zero,
            0,
            Vec2::ZERO,
            1.0,
            NodeMotionSnapshot {
                opacity: Some(0.0),
                ..NodeMotionSnapshot::IDENTITY
            },
            false,
            [0.0, 0.0, 10.0, 10.0],
            Affine2D::IDENTITY,
            false,
        );

        dl.push_layer([0.0, 0.0, 128.0, 128.0], 0.75, 0);
        dl.push_layer([0.0, 0.0, 128.0, 128.0], 0.5, 0);
        dl.emit_quad(EffectQuad {
            rect: [8.0, 104.0, 16.0, 16.0],
            radii: [0.0; 4],
            fills: [Color::hex(0xA855F7).to_premul_linear(), [0.0; 4]],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [0, 0, 0, 0, 0, 0],
        });
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [30.0, 104.0, 20.0, 16.0],
            radii: [3.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.pop_layer();
        dl.pop_layer();

        dl.push_layer([0.0, 0.0, 128.0, 128.0], 1.0, zero_slot);
        dl.push_layer([0.0, 0.0, 128.0, 128.0], 1.0, 0);
        dl.emit_quad(q_solid);
        dl.pop_layer();
        dl.pop_layer();

        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [60.0, 104.0, 20.0, 16.0],
            radii: [4.0; 4],
            blur_px: 4.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [100.0, 104.0, 20.0, 16.0],
            radii: [4.0; 4],
            blur_px: 4.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl.emit_backdrop_blur(BackdropBlurItem {
            rect: [100.0, 104.0, 20.0, 16.0],
            radii: [4.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: zero_slot,
            pad: 0,
        });

        let st = hr.render_frame(&dl, &motion, &mut atlas).expect("render 1");
        assert!(!st.skipped);
        assert!(st.draw_calls >= 5);
        assert!(st.chart_triangles >= 1);
        assert!(hr.backdrop_copy_count() >= 2);
        assert!(hr.kawase_pass_count() >= 3);
        assert!(hr.backdrop_capacity().is_some());
        assert!(hr.aux_alloc_generation() >= 2);

        let st_mot = hr
            .render_motion_only(&dl, &motion, &mut atlas)
            .expect("motion only");
        assert_eq!(st_mot.atlas_upload_bytes, 0);
        assert_eq!(hr.batch_rebuilds(), 1);

        let _ = atlas
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
            .unwrap();
        dl.generation += 1;
        let st_inc = hr
            .render_frame(&dl, &motion, &mut atlas)
            .expect("inc atlas");
        assert!(st_inc.atlas_upload_bytes > 0);

        let img = hr.readback().expect("readback");
        assert_eq!((img.width, img.height), (128, 128));
        assert!(img.pixel_at(20, 20)[0] > 180);
        assert!(hr.last_gpu_time_us() >= 0.0);
        assert!(hr.max_observed_in_flight() <= 2);
    }

    let mut partial = D3d12Renderer::new_headless(256, 256, BackendMode::Auto).expect("partial");
    let mut full = D3d12Renderer::new_headless(256, 256, BackendMode::Auto).expect("full");
    let mut atlas_p = GlyphAtlas::new(64, 4);
    let mut atlas_f = GlyphAtlas::new(64, 4);
    let motion = MotionTable::default();

    let build_dl = |gen_id: u64, right_col: Color, with_bd: bool| {
        let mut dl = DisplayList::default();
        dl.reset([256, 256], Color::hex(0x18181C));
        dl.generation = gen_id;
        dl.emit_quad(EffectQuad {
            rect: [16.0, 16.0, 80.0, 80.0],
            radii: [8.0; 4],
            fills: [Color::hex(0x2563EB).to_premul_linear(), [0.0; 4]],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [0, 0, 0, 0, 0, 0],
        });
        dl.emit_quad(EffectQuad {
            rect: [160.0, 160.0, 64.0, 48.0],
            radii: [6.0; 4],
            fills: [right_col.to_premul_linear(), [0.0; 4]],
            border_shadow: [[0.0; 4], [0.0; 4]],
            metrics: [0.0; 6],
            meta: [0, 0, 0, 0, 0, 0],
        });
        if with_bd {
            dl.emit_backdrop_blur(BackdropBlurItem {
                rect: [152.0, 152.0, 80.0, 64.0],
                radii: [4.0; 4],
                blur_px: 6.0,
                clip_id: 0,
                motion_id: 0,
                pad: 0,
            });
        }
        dl
    };

    let dl0 = build_dl(1, Color::hex(0x10B981), false);
    partial.render_frame(&dl0, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl0, &motion, &mut atlas_f).unwrap();
    assert_eq!(partial.full_render_frames(), 1);
    assert_eq!(partial.partial_scissor_frames(), 0);

    let dl1 = build_dl(2, Color::hex(0xF43F5E), false);
    partial.set_frame_damage(RenderDamage::Partial([158, 158, 68, 52]));
    partial.render_frame(&dl1, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl1, &motion, &mut atlas_f).unwrap();
    assert_eq!(partial.partial_scissor_frames(), 1);

    let img_p = partial.readback().unwrap();
    let img_f = full.readback().unwrap();
    let diff = img_p.diff(&img_f, 0).unwrap();
    assert_eq!(diff.max_channel_diff, 0);
    assert_eq!(diff.differing_pixels, 0);

    let dl2 = build_dl(3, Color::hex(0xF59E0B), true);
    partial.set_frame_damage(RenderDamage::Partial([160, 160, 64, 48]));
    partial.render_frame(&dl2, &motion, &mut atlas_p).unwrap();
    full.render_frame(&dl2, &motion, &mut atlas_f).unwrap();
    let img_p2 = partial.readback().unwrap();
    let img_f2 = full.readback().unwrap();
    assert_eq!(img_p2.diff(&img_f2, 1).unwrap().differing_pixels, 0);

    let dl3 = build_dl(4, Color::hex(0xF59E0B), true);
    partial.set_frame_damage(RenderDamage::Empty);
    let empty_stats = partial.render_frame(&dl3, &motion, &mut atlas_p).unwrap();
    assert!(!empty_stats.skipped);
    assert_eq!(empty_stats.draw_calls, 0);

    let mut hr_pool =
        D3d12Renderer::new_headless_with_capacity(120, 80, 256, 256, BackendMode::Auto)
            .expect("pooled headless");
    let mut atlas = GlyphAtlas::new(64, 4);
    let bg = Color::hex(0x18181C);

    let mut dl = DisplayList::default();
    dl.reset([120, 80], bg);
    dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    hr_pool.render_frame(&dl, &motion, &mut atlas).unwrap();
    let full_img = hr_pool.readback_full_target().unwrap();
    assert_eq!((full_img.width, full_img.height), (256, 256));
    let margin_px = full_img.pixel_at(220, 220);
    assert_eq!(margin_px[3], 255);
    assert!(margin_px[0].abs_diff(0x18) <= 2);
    assert!(margin_px[1].abs_diff(0x18) <= 2);
    assert!(margin_px[2].abs_diff(0x1C) <= 2);

    let mut dl_unclosed = DisplayList::default();
    dl_unclosed.reset([120, 80], bg);
    dl_unclosed.generation = 2;
    dl_unclosed.push_layer([0.0, 0.0, 120.0, 80.0], 0.8, 0);
    dl_unclosed.push_layer([0.0, 0.0, 120.0, 80.0], 0.6, 0);
    dl_unclosed.emit_quad(EffectQuad {
        rect: [10.0, 10.0, 20.0, 20.0],
        radii: [0.0; 4],
        fills: [Color::WHITE.to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    hr_pool
        .render_frame(&dl_unclosed, &motion, &mut atlas)
        .unwrap();

    let mut dl_empty = DisplayList::default();
    dl_empty.reset([120, 80], bg);
    dl_empty.generation = 3;
    hr_pool
        .render_frame(&dl_empty, &motion, &mut atlas)
        .unwrap();

    let mut dl_big = DisplayList::default();
    dl_big.reset([1200, 900], bg);
    dl_big.generation = 4;
    dl_big.push_layer([0.0, 0.0, 1200.0, 900.0], 0.5, 0);
    dl_big.emit_backdrop_blur(BackdropBlurItem {
        rect: [20.0, 20.0, 100.0, 100.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_big.pop_layer();
    hr_pool.render_frame(&dl_big, &motion, &mut atlas).unwrap();
    let bytes_peak = hr_pool.committed_gpu_bytes();

    let mut dl_small = DisplayList::default();
    dl_small.reset([120, 80], bg);
    dl_small.generation = 5;
    hr_pool
        .render_frame(&dl_small, &motion, &mut atlas)
        .unwrap();
    hr_pool.trim_idle_resources().unwrap();
    assert!(hr_pool.committed_gpu_bytes() < bytes_peak);
    assert!(hr_pool.backdrop_capacity().is_none());

    let mut dl_imgs = DisplayList::default();
    dl_imgs.reset([120, 80], bg);
    dl_imgs.generation = 6;
    let px1 = Arc::new(DecodedImage::from_srgb_rgba8(
        1,
        1,
        vec![255, 255, 255, 255],
    ));
    for i in 0..512u32 {
        dl_imgs
            .images
            .push((ResourceId(10_000 + i), Arc::clone(&px1)));
    }
    hr_pool.render_frame(&dl_imgs, &motion, &mut atlas).unwrap();
    assert_eq!(hr_pool.image_cache_len(), 512);

    let mut dl_touch = DisplayList::default();
    dl_touch.reset([120, 80], bg);
    dl_touch.generation = 7;
    dl_touch.images.push((ResourceId(10_000), Arc::clone(&px1)));
    dl_touch.images.push((ResourceId(10_001), Arc::clone(&px1)));
    hr_pool
        .render_frame(&dl_touch, &motion, &mut atlas)
        .unwrap();
    assert_eq!(hr_pool.image_cache_len(), 512);

    let mut dl_lru = DisplayList::default();
    dl_lru.reset([120, 80], bg);
    dl_lru.generation = 8;
    dl_lru.images.push((ResourceId(20_000), Arc::clone(&px1)));
    dl_lru.images.push((ResourceId(20_001), Arc::clone(&px1)));
    dl_lru.images.push((ResourceId(20_002), Arc::clone(&px1)));
    dl_lru.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(0),
    );
    hr_pool.render_frame(&dl_lru, &motion, &mut atlas).unwrap();
    assert_eq!(hr_pool.image_cache_len(), 512);
    assert!(hr_pool.has_cached_image(ResourceId(10_000)));
    assert!(hr_pool.has_cached_image(ResourceId(10_001)));
    assert!(!hr_pool.has_cached_image(ResourceId(10_002)));
    assert!(!hr_pool.has_cached_image(ResourceId(10_003)));
    assert!(!hr_pool.has_cached_image(ResourceId(10_004)));
    assert!(hr_pool.has_cached_image(ResourceId(10_005)));
    assert!(hr_pool.has_cached_image(ResourceId(20_000)));
    assert!(hr_pool.has_cached_image(ResourceId(20_001)));
    assert!(hr_pool.has_cached_image(ResourceId(20_002)));
    assert!(
        hr_pool
            .render_motion_only(&dl_lru, &motion, &mut atlas)
            .is_ok()
    );

    let mut hr_blend = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).expect("blend");
    let fg = Color::rgba8(56, 189, 248, 128);
    let mut dl_blend = DisplayList::default();
    dl_blend.reset([64, 64], bg);
    dl_blend.emit_quad(EffectQuad {
        rect: [8.0, 8.0, 48.0, 48.0],
        radii: [0.0; 4],
        fills: [fg.to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    hr_blend
        .render_frame(&dl_blend, &motion, &mut atlas)
        .unwrap();
    let img_b = hr_blend.readback().unwrap();
    let pixel = img_b.pixel_at(32, 32);
    let expected = blend_over(fg, bg).to_srgb_u8();
    for ch in 0..4 {
        assert!(pixel[ch].abs_diff(expected[ch]) <= 2);
    }

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = headless
        .create_window(
            "telemetry",
            LogicalSize::new(px(64.0), px(64.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let _ = headless.step_window(wid, 16.0).unwrap();
    let tel = headless.gpu_telemetry(wid).expect("telemetry");
    assert_eq!(tel.command_allocators, 2);
    assert!(tel.full_render_frames >= 1);
    assert_eq!(tel, tel.clone());
    assert_ne!(format!("{tel:?}"), format!("{:?}", GpuTelemetry::default()));
    headless.trim_idle_resources(wid).unwrap();
    assert!(headless.close_window(wid));
    assert!(headless.gpu_telemetry(wid).is_none());
    assert!(headless.trim_idle_resources(wid).is_ok());

    let ctx = acquire_shared_context(BackendMode::Software).expect("warp");
    let tracker = Arc::new(GpuMemoryTracker::default());
    let mut ring = FrameRing::new(&ctx.device, &tracker).expect("ring");
    let mut desc = DescriptorTable::new(&ctx.device).expect("desc");
    let tex = create_committed_texture2d(
        &ctx.device,
        &tracker,
        8,
        8,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_PRESENT,
        None,
    )
    .expect("tex");
    let _ = ring.begin_frame(&mut desc, 0).expect("begin");
    transition_resource(
        &ring.cmd_list,
        &tex.resource,
        D3D12_RESOURCE_STATE_PRESENT,
        D3D12_RESOURCE_STATE_PRESENT,
    );
    let _ = ring.end_and_submit(&ctx.queue).expect("submit");
    ring.drain(&mut desc, 0);

    let mut hr = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).expect("headless");
    let backend_ref: &mut dyn RendererBackend = &mut hr;
    backend_ref.set_in_modal_loop(true);
    backend_ref.trim_idle_resources().unwrap();

    let mut dl_unpremul = DisplayList::default();
    dl_unpremul.reset([64, 64], Color::TRANSPARENT);
    dl_unpremul.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 32.0, 32.0],
        [0.0; 4],
        Color::rgba8(200, 100, 50, 128).to_premul_linear(),
        0,
        0,
    ));
    hr.render_frame(&dl_unpremul, &motion, &mut atlas).unwrap();
    let img_u = hr.readback().unwrap();
    let mid = img_u.pixel_at(16, 16);
    assert!(mid[3] > 0 && mid[3] < 255);

    let mut dl_edge = DisplayList::default();
    dl_edge.reset([96, 96], bg);
    dl_edge.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    dl_edge.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 40.0, 40.0],
        [0.0; 4],
        [0.3, 0.5, 0.8, 1.0],
        0,
        0,
    ));
    dl_edge.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_edge.charts.push(ChartDrawItem {
        tess: Arc::new(TessellatedChart::default()),
        clip_id: 0,
        motion_id: 0,
    });
    dl_edge.items.push(RenderBatch::Chart(0));
    dl_edge.items.push(RenderBatch::BackdropBlur(999));
    dl_edge.items.push(RenderBatch::PopLayer);
    hr.render_frame(&dl_edge, &motion, &mut atlas).unwrap();

    hr.set_frame_damage(RenderDamage::Partial([60, 60, 20, 20]));
    hr.render_frame(&dl_edge, &motion, &mut atlas).unwrap();

    let mut mot_bd = MotionTable::new();
    let mut app_tmp = App::new();
    let wid_tmp = app_tmp.create_window(
        "bd-mot",
        LogicalSize::new(px(96.0), px(96.0)),
        ScaleFactor::ONE,
    );
    let root_tmp = app_tmp.window(wid_tmp).unwrap().root();
    let (slot_bd, _) = mot_bd.bind_node_with_parent(
        root_tmp,
        0,
        Vec2::new(20.0, 20.0),
        1.0,
        NodeMotionSnapshot {
            translate: Vec2::new(40.0, 0.0),
            ..NodeMotionSnapshot::IDENTITY
        },
    );
    let bds = [
        BackdropBlurItem {
            rect: [8.0, 8.0, 32.0, 32.0],
            radii: [4.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: slot_bd,
            pad: 0,
        },
        BackdropBlurItem {
            rect: [72.0, 8.0, 32.0, 32.0],
            radii: [4.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        },
    ];
    let wr0 = backdrop_world_rect(&bds[0], &mot_bd);
    assert!((wr0[0] - 48.0).abs() < 1e-3);
    assert_eq!(
        expand_rect_over_backdrops([44, 12, 10, 10], &bds, &mot_bd, (256, 256)),
        RenderDamage::Partial([28, 0, 96, 60])
    );
    assert_eq!(
        expand_rect_over_backdrops([0, 0, 230, 230], &bds, &mot_bd, (256, 256)),
        RenderDamage::Full
    );

    let mut dl_layer_bd = DisplayList::default();
    dl_layer_bd.reset([128, 128], bg);
    dl_layer_bd.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 128.0, 128.0],
        [0.0; 4],
        Color::hex(0xEF4444).to_premul_linear(),
        0,
        0,
    ));
    dl_layer_bd.push_layer([0.0, 0.0, 128.0, 128.0], 0.5, 0);
    dl_layer_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [16.0, 16.0, 48.0, 48.0],
        radii: [0.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_layer_bd.pop_layer();
    let mut hr_layer = D3d12Renderer::new_headless(128, 128, BackendMode::Auto).expect("layer bd");
    hr_layer
        .render_frame(&dl_layer_bd, &mot_bd, &mut atlas)
        .unwrap();
    let l_img = hr_layer.readback().unwrap();
    assert!(l_img.pixel_at(40, 40)[0] > 100);
    hr_layer.set_frame_damage(RenderDamage::Partial([80, 80, 16, 16]));
    dl_layer_bd.generation += 1;
    hr_layer
        .render_frame(&dl_layer_bd, &mot_bd, &mut atlas)
        .unwrap();
    assert!(hr_layer.partial_scissor_frames() >= 1);

    let mut dl_bd_mot = DisplayList::default();
    dl_bd_mot.reset([96, 96], bg);
    dl_bd_mot.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 32.0, 32.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: slot_bd,
        pad: 0,
    });
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atlas).unwrap();

    let mut atl_a = GlyphAtlas::new(64, 4);
    atl_a.begin_frame(1, 0);
    let px4 = [255u8, 128, 64, 255].repeat(4 * 4);
    let _ = atl_a
        .alloc_upload(AtlasKind::Color, 4, 4, 0, 0, &px4)
        .unwrap();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_a).unwrap();
    let _ = atl_a
        .alloc_upload(AtlasKind::Color, 4, 4, 0, 0, &px4)
        .unwrap();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_a).unwrap();

    let mut atl_b = GlyphAtlas::new(64, 4);
    atl_b.begin_frame(1, 0);
    let _ = atl_b
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &px4)
        .unwrap();
    let _ = atl_b.drain_dirty_uploads();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_b).unwrap();
    let _ = atl_b
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &px4)
        .unwrap();
    let _ = atl_b.drain_dirty_uploads();
    hr.render_frame(&dl_bd_mot, &mot_bd, &mut atl_b).unwrap();

    let mut dl_buf_grow = DisplayList::default();
    dl_buf_grow.reset([96, 96], bg);
    for i in 0..300u32 {
        dl_buf_grow.emit_quad(EffectQuad::solid(
            [(i % 10) as f32, (i / 10) as f32, 4.0, 4.0],
            [0.0; 4],
            [0.2, 0.4, 0.6, 1.0],
            0,
            0,
        ));
    }
    hr.render_frame(&dl_buf_grow, &mot_bd, &mut atl_b).unwrap();

    struct SkipBackend {
        skips: VecDeque<bool>,
        structural_renders: usize,
        motion_renders: usize,
        fence: u64,
    }
    impl RendererBackend for SkipBackend {
        fn backend_name(&self) -> &'static str {
            "skip-mock"
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            let skipped = self.skips.pop_front().unwrap_or(false);
            if !skipped {
                self.structural_renders += 1;
                self.fence += 1;
            }
            Ok(RenderStats {
                draw_calls: usize::from(!skipped),
                backend_name: "skip-mock",
                skipped,
                ..Default::default()
            })
        }
        fn render_motion_only(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            let skipped = self.skips.pop_front().unwrap_or(false);
            if !skipped {
                self.motion_renders += 1;
                self.fence += 1;
            }
            Ok(RenderStats {
                draw_calls: usize::from(!skipped),
                backend_name: "skip-mock",
                skipped,
                ..Default::default()
            })
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("mock".into()))
        }
    }

    let mut app_s = App::new();
    let wid_s = app_s.create_window(
        "skip-test",
        LogicalSize::new(px(160.0), px(120.0)),
        ScaleFactor::ONE,
    );
    let node = {
        let w = app_s.window_mut(wid_s).expect("window");
        let root = w.root();
        w.create_box(
            root,
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default().with_background(Color::hex(0x224466)),
        )
        .expect("box")
    };
    let mut backend = SkipBackend {
        skips: VecDeque::from([true, false]),
        structural_renders: 0,
        motion_renders: 0,
        fence: 0,
    };

    let f1 = app_s
        .step_window_with(wid_s, 0.016, 0.016, &mut backend)
        .expect("f1");
    assert!(f1.render_stats.skipped);
    assert!(!f1.did_render);
    assert!(!f1.idle);
    assert!(app_s.window_needs_work(wid_s));
    assert_eq!(backend.structural_renders, 0);

    let f2 = app_s
        .step_window_with(wid_s, 0.032, 0.016, &mut backend)
        .expect("f2");
    assert!(!f2.render_stats.skipped);
    assert!(f2.did_render);
    assert_eq!(backend.structural_renders, 1);

    let f3 = app_s
        .step_window_with(wid_s, 0.048, 0.016, &mut backend)
        .expect("f3");
    assert!(f3.idle);

    let w = app_s.window_mut(wid_s).expect("window");
    let _ = w.animate_scalar(
        Some(node),
        PropertyKind::TranslateX,
        0.0,
        10.0,
        TransitionCurve::Timed {
            duration_s: 0.05,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    backend.skips = VecDeque::from([false, true, true, false]);
    let f4 = app_s
        .step_window_with(wid_s, 0.064, 0.016, &mut backend)
        .expect("bind motion slot");
    assert!(f4.did_render);

    let f5 = app_s
        .step_window_with(wid_s, 0.200, 0.136, &mut backend)
        .expect("final motion skipped");
    assert!(f5.render_stats.skipped);
    assert!(!f5.did_render);
    assert!(!f5.idle);
    assert!(app_s.window_needs_work(wid_s));

    let f5b = app_s
        .step_window_with(wid_s, 0.208, 0.008, &mut backend)
        .expect("retry motion skipped");
    assert!(f5b.render_stats.skipped);
    assert!(!f5b.did_render);
    assert!(!f5b.idle);

    let f6 = app_s
        .step_window_with(wid_s, 0.216, 0.008, &mut backend)
        .expect("final motion retried");
    assert!(!f6.render_stats.skipped);
    assert!(f6.did_render);
    assert!(f6.motion_only_update);
    assert_eq!(backend.motion_renders, 1);
    assert_eq!(backend.backend_name(), "skip-mock");
    assert!(backend.completed_fence() > 0);
    assert!(backend.readback().is_err());
}

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn verify_d3d12_error_seams_hardening() {
    use std::sync::Arc;

    use bytes::Bytes;
    use windows::{
        Win32::{
            Foundation::{E_FAIL, RECT},
            Graphics::{
                Direct3D12::{
                    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_NONE,
                    D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_RENDER_TARGET, ID3D12CommandAllocator, ID3D12Device,
                    ID3D12Resource,
                },
                Dxgi::{
                    Common::{
                        DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_R8G8B8A8_UNORM,
                        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_SAMPLE_DESC,
                    },
                    DXGI_ADAPTER_DESC1, DXGI_ADAPTER_FLAG_SOFTWARE,
                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, DXGI_SCALING_STRETCH,
                    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                    DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    IDXGIAdapter1, IDXGISwapChain3,
                },
            },
        },
        core::{IUnknown, Interface},
    };

    use crate::{
        animation::MotionTable,
        chart::{GpuChartVertex, TessellatedChart},
        math::Vec2,
        platform::windows::{dcomp::Win32DCompPresenter, window::Win32Window},
        render::{
            capacity::surface_err,
            d3d12::{
                device::{
                    acquire_shared_context, create_context_with_full_ops, d3d_init_err,
                    enum_adapter_with_flag_ops, find_first_hardware_adapter,
                },
                memory::{
                    DefaultBuffer, DescriptorTable, FrameRing, FrameUploadArena, GpuMemoryTracker,
                    PERSISTENT_SRV_CAPACITY, RTV_CAPACITY, SceneGpuBuffers,
                    TRANSIENT_SRV_PER_FRAME, alloc_mapped_upload, create_committed_buffer,
                    create_committed_texture2d, create_direct_cmd_list_with,
                    create_query_heap_with, create_query_readback_with, require_com,
                },
                pipeline::{pipeline_err, serialize_root_sig_with},
                renderer::{
                    D3d12Renderer, backdrop_world_rect, d3d_readback_err, evict_on_removed,
                },
                swapchain::{
                    DCompSwapChainPresenter, SWAPCHAIN_BUFFER_COUNT, alloc_rtv_slots,
                    checked_dirty_rect, create_dcomp_swapchain_with,
                },
            },
            types::{RenderDamage, RendererBackend},
        },
        resources::{DecodedImage, ResourceId},
        runtime::types::{Dispatcher, WindowConfig},
        scene::{
            BackdropBlurItem, ChartDrawItem, DisplayList, GpuAmbientBackdrop, GpuBrandLoader,
            TexQuad, TexSource,
        },
        text::atlas::{AtlasKind, GlyphAtlas},
    };

    let _ = d3d_init_err(E_FAIL.into());
    let _ = pipeline_err(E_FAIL.into());
    let _ = d3d_readback_err(E_FAIL.into());

    assert!(serialize_root_sig_with(&mut |_| Err(E_FAIL.into())).is_err());
    assert!(serialize_root_sig_with(&mut |_| Ok(())).is_err());

    let ctx = acquire_shared_context(BackendMode::Software).expect("warp ctx");
    evict_on_removed(&ctx, false);
    evict_on_removed(&ctx, true);
    let ctx = acquire_shared_context(BackendMode::Software).expect("warp ctx 2");

    for sw_flag in [true, false] {
        assert!(
            find_first_hardware_adapter::<IDXGIAdapter1, ID3D12Device, windows::core::Error>(
                &mut |i| {
                    if i == 0 {
                        enum_adapter_with_flag_ops(
                            &mut || unsafe {
                                ctx.factory.EnumAdapterByGpuPreference(
                                    0,
                                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                                )
                            },
                            &mut |_| {
                                Ok(DXGI_ADAPTER_DESC1 {
                                    Flags: if sw_flag {
                                        DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32
                                    } else {
                                        0
                                    },
                                    ..Default::default()
                                })
                            },
                        )
                    } else {
                        Err(E_FAIL.into())
                    }
                },
                &mut |_| None,
            )
            .is_none()
        );
    }

    for fail_at in 0..2u8 {
        assert!(
            create_context_with_full_ops(
                BackendMode::Software,
                &mut || Ok(ctx.factory.clone()),
                &mut |_, _| Ok((ctx.device.clone(), ctx.adapter_key)),
                &mut |_, _| Ok(ctx.queue.clone()),
                &mut |_| {
                    if fail_at == 0 {
                        Err(RenderError::DeviceInit("rs fail".into()))
                    } else {
                        Ok(ctx.root_sig.clone())
                    }
                },
                &mut |_, _, _, _| Err(RenderError::DeviceInit("pso fail".into())),
            )
            .is_err()
        );
    }

    assert!(checked_dirty_rect(Some([0, 0, 10, 10]), (100, u32::MAX)).is_none());
    assert!(checked_dirty_rect(Some([0, u32::MAX, 10, 10]), (100, 100)).is_none());
    assert!(checked_dirty_rect(Some([0, 10, u32::MAX, 10]), (100, 100)).is_none());
    assert!(checked_dirty_rect(Some([0, 10, 10, u32::MAX]), (100, 100)).is_none());
    assert!(checked_dirty_rect(Some([0, 10, 10, i32::MAX as u32]), (100, 100)).is_none());
    assert_eq!(
        checked_dirty_rect(Some([0, 10, 10, (i32::MAX as u32) - 10]), (100, 100)),
        Some(RECT {
            left: 0,
            top: 10,
            right: 10,
            bottom: 100,
        })
    );

    let mut desc_rtv_full = DescriptorTable::new(&ctx.device).expect("desc");
    for _ in 0..RTV_CAPACITY {
        desc_rtv_full.alloc_rtv().unwrap();
    }
    assert!(alloc_rtv_slots(&mut desc_rtv_full).is_err());

    let make_sc1 = || {
        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: 64,
            Height: 64,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: SWAPCHAIN_BUFFER_COUNT as u32,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
        };
        unsafe {
            ctx.factory
                .CreateSwapChainForComposition(&ctx.queue, &sc_desc, None)
        }
        .map_err(surface_err)
    };
    for fail_at in 0..4u8 {
        assert!(
            create_dcomp_swapchain_with(
                &mut || {
                    if fail_at == 0 {
                        Err(RenderError::Surface("sc fail".into()))
                    } else {
                        make_sc1()
                    }
                },
                &mut |sc1| {
                    if fail_at == 1 {
                        Err(RenderError::Surface("sc3 fail".into()))
                    } else {
                        Interface::cast(sc1).map_err(surface_err)
                    }
                },
                &mut |sc3| {
                    if fail_at == 2 {
                        Err(RenderError::Surface("unk fail".into()))
                    } else {
                        Interface::cast(sc3).map_err(surface_err)
                    }
                },
                &mut |_| Err(RenderError::Surface("content fail".into())),
            )
            .is_err()
        );
    }

    let tracker = Arc::new(GpuMemoryTracker::default());
    assert!(require_com::<ID3D12Resource>(None, "missing").is_err());
    assert!(
        alloc_mapped_upload(&ctx.device, &tracker, 256, &mut |_| Err(surface_err(
            "map fail"
        )))
        .is_err()
    );
    assert!(FrameUploadArena::new(&ctx.device, &tracker, 1u64 << 48).is_err());
    let mut arena = FrameUploadArena::new(&ctx.device, &tracker, 256).unwrap();
    let mut retired = Vec::new();
    assert!(
        arena
            .reserve_structured::<u8>(&ctx.device, &tracker, &mut retired, 1usize << 48)
            .is_err()
    );
    let _ = arena
        .reserve_structured::<u8>(&ctx.device, &tracker, &mut retired, 1)
        .unwrap();

    for fail_at in 0..2u8 {
        assert!(
            create_direct_cmd_list_with(
                &mut || {
                    if fail_at == 0 {
                        Err(surface_err("cl fail"))
                    } else {
                        let alloc: ID3D12CommandAllocator = unsafe {
                            ctx.device
                                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                        }
                        .expect("alloc");
                        unsafe {
                            ctx.device.CreateCommandList(
                                0,
                                D3D12_COMMAND_LIST_TYPE_DIRECT,
                                &alloc,
                                None,
                            )
                        }
                        .map_err(surface_err)
                    }
                },
                &mut |_| Err(surface_err("close fail")),
            )
            .is_err()
        );
    }
    assert!(create_query_heap_with(&mut |_| Err(surface_err("qh fail"))).is_err());
    assert!(create_query_heap_with(&mut |_| Ok(())).is_err());
    for fail_at in 0..2u8 {
        assert!(
            create_query_readback_with(
                &mut || {
                    if fail_at == 0 {
                        Err(surface_err("rb fail"))
                    } else {
                        create_committed_buffer(
                            &ctx.device,
                            &tracker,
                            256,
                            D3D12_HEAP_TYPE_READBACK,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )
                    }
                },
                &mut |_| Err(surface_err("map rb fail")),
            )
            .is_err()
        );
    }

    tracker.set_fail_on_op(1);
    assert!(FrameRing::new(&ctx.device, &tracker).is_err());
    tracker.set_fail_on_op(0);

    let mut ring = FrameRing::new(&ctx.device, &tracker).unwrap();
    let mut desc = DescriptorTable::new(&ctx.device).unwrap();
    ring.set_test_faults(true, false);
    assert!(ring.begin_frame(&mut desc, ctx.timestamp_freq).is_err());
    ring.set_test_faults(false, true);
    let _ = ring.begin_frame(&mut desc, ctx.timestamp_freq).unwrap();
    assert!(ring.end_and_submit(&ctx.queue).is_err());
    unsafe {
        let _ = ring.cmd_list.Close();
    }
    ring.set_test_faults(false, false);

    let mut db = DefaultBuffer::new(
        &ctx.device,
        &tracker,
        &mut desc,
        16,
        16,
        true,
        D3D12_RESOURCE_STATE_COMMON,
    )
    .unwrap();
    let _ = ring.begin_frame(&mut desc, ctx.timestamp_freq).unwrap();
    let big_bytes = vec![0u8; 512];
    let mut db_no_srv = DefaultBuffer::new(
        &ctx.device,
        &tracker,
        &mut desc,
        16,
        16,
        false,
        D3D12_RESOURCE_STATE_COMMON,
    )
    .unwrap();
    db_no_srv
        .upload_bytes(
            &ctx.device,
            &tracker,
            &mut desc,
            &ring.cmd_list,
            &mut arena,
            &mut retired,
            2,
            1,
            &big_bytes,
        )
        .unwrap();
    db.upload_bytes(
        &ctx.device,
        &tracker,
        &mut desc,
        &ring.cmd_list,
        &mut arena,
        &mut retired,
        2,
        1,
        &big_bytes,
    )
    .unwrap();
    tracker.set_fail_on_op(1);
    assert!(
        db.upload_bytes(
            &ctx.device,
            &tracker,
            &mut desc,
            &ring.cmd_list,
            &mut arena,
            &mut retired,
            3,
            1,
            &[0u8; 1024],
        )
        .is_err()
    );
    for _ in 0..PERSISTENT_SRV_CAPACITY {
        if desc.alloc_persistent_srv(0).is_err() {
            break;
        }
    }
    assert!(
        db.upload_bytes(
            &ctx.device,
            &tracker,
            &mut desc,
            &ring.cmd_list,
            &mut arena,
            &mut retired,
            4,
            1,
            &[0u8; 1024],
        )
        .is_err()
    );
    tracker.set_fail_on_op(1);
    assert!(
        db.upload_bytes(
            &ctx.device,
            &tracker,
            &mut desc,
            &ring.cmd_list,
            &mut arena,
            &mut retired,
            5,
            1,
            &[0u8; 16],
        )
        .is_err()
    );
    let _ = ring.end_and_submit(&ctx.queue).unwrap();
    ring.drain(&mut desc, ctx.timestamp_freq);

    {
        let mut d_few = DescriptorTable::new(&ctx.device).unwrap();
        for _ in 0..(PERSISTENT_SRV_CAPACITY - 2) {
            d_few.alloc_persistent_srv(0).unwrap();
        }
        assert!(SceneGpuBuffers::new(&ctx.device, &tracker, &mut d_few).is_err());
        let mut d_ok = DescriptorTable::new(&ctx.device).unwrap();
        tracker.set_fail_on_op(4);
        assert!(SceneGpuBuffers::new(&ctx.device, &tracker, &mut d_ok).is_err());
        tracker.set_fail_on_op(0);
    }

    for fail_at in 0..6u8 {
        assert!(
            D3d12Renderer::build_with_ops(
                Ok(Arc::clone(&ctx)),
                &mut |c| {
                    if fail_at == 0 {
                        return Err(surface_err("desc fail"));
                    }
                    let mut d = DescriptorTable::new(&c.device).expect("desc");
                    if fail_at == 3 {
                        for _ in 0..(PERSISTENT_SRV_CAPACITY - 2) {
                            d.alloc_persistent_srv(0).expect("srv");
                        }
                    } else if fail_at == 4 {
                        for _ in 0..(PERSISTENT_SRV_CAPACITY - 6) {
                            d.alloc_persistent_srv(0).expect("srv");
                        }
                    } else if fail_at == 5 {
                        for _ in 0..RTV_CAPACITY {
                            d.alloc_rtv().expect("rtv");
                        }
                    }
                    Ok(d)
                },
                &mut |c, t| {
                    if fail_at == 1 {
                        Err(surface_err("ring fail"))
                    } else {
                        FrameRing::new(&c.device, t)
                    }
                },
                &mut |c, t| {
                    if fail_at == 2 {
                        Err(surface_err("fb fail"))
                    } else {
                        create_committed_texture2d(
                            &c.device,
                            t,
                            1,
                            1,
                            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
                            D3D12_RESOURCE_FLAG_NONE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            None,
                        )
                    }
                },
                &mut |_, _, _| {
                    if fail_at == 5 {
                        Ok((None, Some((64, 64, 64, 64))))
                    } else {
                        Ok((None, None))
                    }
                },
            )
            .is_err()
        );
    }

    {
        let _isolation = HostIsolationGuard::enter();
        let cfg = WindowConfig {
            title: String::from("DCompSeamTest"),
            size: LogicalSize::new(px(120.0), px(80.0)),
            min_size: None,
            max_size: None,
            resizable: true,
            borderless_chrome: true,
            dark_mode: true,
        };
        let win_c = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("win c");
        let make_sc = |dc: &Win32DCompPresenter| {
            let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 128,
                Height: 128,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: SWAPCHAIN_BUFFER_COUNT as u32,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
            };
            let sc1 = unsafe {
                ctx.factory
                    .CreateSwapChainForComposition(&ctx.queue, &sc_desc, None)
            }
            .expect("sc1");
            let sc3: IDXGISwapChain3 = Interface::cast(&sc1).expect("sc3");
            let unk: IUnknown = Interface::cast(&sc3).expect("unk");
            dc.set_content(&unk).expect("set_content");
            Ok(sc3)
        };
        let mut d_sc_ok = DescriptorTable::new(&ctx.device).unwrap();
        let mut pres_opt = None;
        for fail_at in 0..=3u8 {
            let mut d_tmp = DescriptorTable::new(&ctx.device).unwrap();
            if fail_at == 1 {
                for _ in 0..RTV_CAPACITY {
                    d_tmp.alloc_rtv().unwrap();
                }
            }
            let d_ref = if fail_at == 3 {
                &mut d_sc_ok
            } else {
                &mut d_tmp
            };
            let dcomp = Win32DCompPresenter::new(win_c.hwnd()).unwrap();
            let res = DCompSwapChainPresenter::new_with(
                &ctx,
                &tracker,
                d_ref,
                dcomp,
                (120, 80),
                (128, 128),
                &mut |dc| {
                    if fail_at == 0 {
                        Err(surface_err("create_sc fail"))
                    } else {
                        make_sc(dc)
                    }
                },
                &mut |sc, i| {
                    if fail_at == 2 {
                        Err(surface_err("get_buf fail"))
                    } else {
                        unsafe { sc.GetBuffer(i) }.map_err(surface_err)
                    }
                },
            );
            if fail_at == 3 {
                pres_opt = Some(res.unwrap());
            } else {
                assert!(res.is_err());
            }
        }
        let mut pres = pres_opt.unwrap();
        for fail_at in 0..2u8 {
            assert!(
                pres.resize_buffers_in_place_with(
                    &ctx.device,
                    &d_sc_ok,
                    if fail_at == 0 {
                        (256, 256)
                    } else {
                        (1024, 1024)
                    },
                    &mut |sc, (w, h)| {
                        if fail_at == 0 {
                            Err(surface_err("do_resize fail"))
                        } else {
                            unsafe {
                                sc.ResizeBuffers(
                                    SWAPCHAIN_BUFFER_COUNT as u32,
                                    w,
                                    h,
                                    DXGI_FORMAT_R8G8B8A8_UNORM,
                                    DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                                )
                            }
                            .map_err(surface_err)
                        }
                    },
                    &mut |_, _| Err(surface_err("resize get_buf fail")),
                )
                .is_err()
            );
        }
        let mut resize_fail =
            |_: &mut DCompSwapChainPresenter, _: (u32, u32)| Err(surface_err("resize_with fail"));
        assert!(pres.resize_with(2048, 2048, &mut resize_fail).is_err());
        let _ = pres.resize_with(64, 64, &mut resize_fail).unwrap();
        assert!(
            pres.trim_capacity_with(&mut |_, _| Err(surface_err("trim_with fail")))
                .is_err()
        );
    }

    let mut hr = D3d12Renderer::new_headless(64, 64, BackendMode::Software).unwrap();
    let backend_dyn: &dyn RendererBackend = &hr;
    let _ = backend_dyn.last_gpu_time_us();

    let dummy_tex = create_committed_texture2d(
        &ctx.device,
        hr.tracker_ref(),
        4,
        4,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_RENDER_TARGET,
        None,
    )
    .unwrap();
    for fail_at in 0..4u8 {
        assert!(
            hr.readback_texture_region_with(
                &dummy_tex.resource,
                4,
                4,
                &mut |d, t, b| {
                    if fail_at == 0 {
                        Err(surface_err("rb fail"))
                    } else {
                        create_committed_buffer(
                            d,
                            t,
                            b,
                            D3D12_HEAP_TYPE_READBACK,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                        )
                    }
                },
                &mut |r, d, f| {
                    if fail_at == 1 {
                        Err(surface_err("rb begin fail"))
                    } else {
                        r.begin_frame(d, f)
                    }
                },
                &mut |r, q| {
                    if fail_at == 2 {
                        Err(surface_err("rb submit fail"))
                    } else {
                        r.end_and_submit(q)
                    }
                },
                &mut |_| Err(surface_err("rb map fail")),
            )
            .is_err()
        );
        if fail_at == 2 {
            unsafe {
                let _ = hr.ring_mut().cmd_list.Close();
            }
        }
    }

    let mut atlas = GlyphAtlas::new(64, 4);
    let mot = MotionTable::default();
    let dl_empty = DisplayList::default();
    hr.render_frame(&dl_empty, &mot, &mut atlas).unwrap();
    hr.touch_cached_image((ResourceId(999_999), 1, 1));

    let mut dl_bd = DisplayList::default();
    dl_bd.reset([64, 64], Color::hex(0x18181C));
    dl_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [0.0, 0.0, 64.0, 64.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    hr.resize_surface(64, 64).unwrap();
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    hr.set_frame_damage(RenderDamage::Partial([9999, 9999, 10, 10]));
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    hr.set_frame_damage(RenderDamage::Partial([8, 8, 16, 16]));
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();
    dl_bd.reset([700, 700], Color::hex(0x18181C));
    dl_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [0.0, 0.0, 700.0, 700.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    hr.render_frame(&dl_bd, &mot, &mut atlas).unwrap();

    let mut dl_bad_img = DisplayList::default();
    dl_bad_img.reset([64, 64], Color::hex(0x18181C));
    dl_bad_img.images.push((
        ResourceId(777),
        Arc::new(DecodedImage {
            width: 2,
            height: 2,
            pixels: Bytes::from_static(&[1, 2, 3, 4]),
        }),
    ));
    dl_bad_img.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 4.0, 4.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, 2, 0],
        },
        TexSource::Image(0),
    );
    hr.render_frame(&dl_bad_img, &mot, &mut atlas).unwrap();

    let mut hr_fault = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
    hr_fault.ring_mut().set_test_faults(true, false);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas).is_err());
    hr_fault.ring_mut().set_test_faults(false, false);

    hr_fault.tracker_ref().set_fail_on_op(1);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas).is_err());
    unsafe {
        let _ = hr_fault.ring_mut().cmd_list.Close();
    }
    hr_fault.tracker_ref().set_fail_on_op(0);
    hr_fault.render_frame(&dl_empty, &mot, &mut atlas).unwrap();

    hr_fault.ring_mut().set_test_faults(false, true);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas).is_err());
    hr_fault.ring_mut().set_test_faults(false, false);

    let mut atlas2 = GlyphAtlas::new(64, 4);
    let _ = atlas2
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
        .unwrap();
    hr_fault.tracker_ref().set_fail_on_op(1);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).is_err());
    unsafe {
        let _ = hr_fault.ring_mut().cmd_list.Close();
    }
    hr_fault.tracker_ref().set_fail_on_op(2);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).is_err());
    unsafe {
        let _ = hr_fault.ring_mut().cmd_list.Close();
    }
    hr_fault.tracker_ref().set_fail_on_op(0);
    hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).unwrap();
    let _ = atlas2
        .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
        .unwrap();
    hr_fault.tracker_ref().set_fail_on_op(1);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).is_err());
    unsafe {
        let _ = hr_fault.ring_mut().cmd_list.Close();
    }
    hr_fault.tracker_ref().set_fail_on_op(0);
    hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).unwrap();

    hr_fault.tracker_ref().set_fail_on_op(1);
    assert!(hr_fault.render_frame(&dl_empty, &mot, &mut atlas2).is_err());
    hr_fault.tracker_ref().set_fail_on_op(0);

    let mut dl_full = DisplayList::default();
    dl_full.reset([64, 64], Color::hex(0x18181C));
    dl_full.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    let mut big_tess = TessellatedChart::default();
    big_tess.vertices.resize(
        3,
        GpuChartVertex {
            pos: [0.0, 0.0],
            color: [1.0; 4],
            aa_coord: 0.0,
            aa_feather: 1.0,
        },
    );
    big_tess.indices.extend_from_slice(&[0, 1, 2]);
    dl_full.emit_chart(ChartDrawItem {
        tess: Arc::new(big_tess),
        clip_id: 0,
        motion_id: 0,
    });
    dl_full.images.push((
        ResourceId(888),
        Arc::new(DecodedImage {
            width: 2,
            height: 2,
            pixels: Bytes::from_static(&[255; 16]),
        }),
    ));
    dl_full.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 4.0, 4.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, 2, 0],
        },
        TexSource::Image(0),
    );
    dl_full.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
    dl_full.emit_backdrop_blur(BackdropBlurItem {
        rect: [0.0, 0.0, 32.0, 32.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_full.emit_brand_loader(GpuBrandLoader {
        rect: [8.0, 8.0, 32.0, 32.0],
        opacity: 1.0,
        clip_id: 0,
        motion_id: 0,
        variant: 0,
    });
    dl_full.pop_layer();

    for op in 1..=26u64 {
        let mut h_step = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        let mut a_step = GlyphAtlas::new(64, 4);
        let _ = a_step
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
            .unwrap();
        let _ = h_step.render_frame(&dl_empty, &mot, &mut a_step).unwrap();
        let mut dl_run = dl_full.clone();
        dl_run.generation = 100 + op;
        h_step.tracker_ref().set_fail_on_op(op);
        let _ = h_step.render_frame(&dl_run, &mot, &mut a_step);
        h_step.tracker_ref().set_fail_on_op(0);
    }

    let mut h_off = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
    let mut dl_big_vp = DisplayList::default();
    dl_big_vp.reset([300, 300], Color::hex(0x18181C));
    h_off.tracker_ref().set_fail_on_op(1);
    assert!(h_off.render_frame(&dl_big_vp, &mot, &mut atlas).is_err());
    h_off.tracker_ref().set_fail_on_op(0);

    {
        let mut h_rtv2 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        while h_rtv2.descriptors_mut().alloc_rtv().is_ok() {}
        assert!(h_rtv2.render_frame(&dl_full, &mot, &mut atlas).is_err());
    }
    {
        let mut h_rtv3 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        while h_rtv3.descriptors_mut().alloc_rtv().is_ok() {}
        let mut dl_layer_only = DisplayList::default();
        dl_layer_only.reset([64, 64], Color::hex(0x18181C));
        dl_layer_only.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
        dl_layer_only.pop_layer();
        assert!(
            h_rtv3
                .render_frame(&dl_layer_only, &mot, &mut atlas)
                .is_err()
        );
    }
    {
        let mut h_srv1 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        let mut a_srv = GlyphAtlas::new(64, 4);
        let _ = a_srv
            .alloc_upload(AtlasKind::Mask, 4, 4, 0, 0, &[255u8; 64])
            .unwrap();
        while h_srv1.descriptors_mut().alloc_persistent_srv(0).is_ok() {}
        assert!(h_srv1.render_frame(&dl_empty, &mot, &mut a_srv).is_err());
    }
    {
        let mut h_srv2 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        while h_srv2.descriptors_mut().alloc_persistent_srv(0).is_ok() {}
        assert!(h_srv2.render_frame(&dl_full, &mot, &mut atlas).is_err());
    }
    {
        let mut h_srv3 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        let _ = h_srv3.render_frame(&dl_empty, &mot, &mut atlas).unwrap();
        while h_srv3.descriptors_mut().alloc_persistent_srv(0).is_ok() {}
        assert!(h_srv3.render_frame(&dl_bd, &mot, &mut atlas).is_err());
    }
    {
        let mut h_srv4 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        while h_srv4.descriptors_mut().alloc_persistent_srv(0).is_ok() {}
        let mut dl_layer_only = DisplayList::default();
        dl_layer_only.reset([64, 64], Color::hex(0x18181C));
        dl_layer_only.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
        dl_layer_only.pop_layer();
        assert!(
            h_srv4
                .render_frame(&dl_layer_only, &mot, &mut atlas)
                .is_err()
        );
    }
    {
        let mut h_tsrv = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        h_tsrv.descriptors_mut().set_lock_transient(true);
        for s in 0..2 {
            while h_tsrv.descriptors_mut().alloc_transient_srv(s).is_ok() {}
        }
        assert!(h_tsrv.render_frame(&dl_full, &mot, &mut atlas).is_err());
    }
    {
        let mut h_tsrv2 = D3d12Renderer::new_headless(64, 64, BackendMode::Auto).unwrap();
        h_tsrv2.descriptors_mut().set_lock_transient(true);
        for s in 0..2 {
            for _ in 0..(TRANSIENT_SRV_PER_FRAME - 2) {
                h_tsrv2.descriptors_mut().alloc_transient_srv(s).unwrap();
            }
        }
        assert!(h_tsrv2.render_frame(&dl_full, &mot, &mut atlas).is_err());
    }

    let mut mot_id = MotionTable::new();
    let mut app_id = App::new();
    let wid_id = app_id.create_window(
        "id-mot",
        LogicalSize::new(px(64.0), px(64.0)),
        ScaleFactor::ONE,
    );
    let root_id = app_id.window(wid_id).unwrap().root();
    let (id_slot, _) =
        mot_id.bind_node_with_parent(root_id, 0, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    let bd_id = BackdropBlurItem {
        rect: [4.0, 4.0, 12.0, 12.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: id_slot,
        pad: 0,
    };
    assert_eq!(backdrop_world_rect(&bd_id, &mot_id), bd_id.rect);
}

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn bench_pso_library_load_all_9_us(iters: usize) -> f64 {
    use std::time::{Duration, Instant};

    use crate::render::d3d12::{
        device::acquire_shared_context,
        pipeline::{PSO_COUNT, serialize_psos_to_library, try_load_psos_from_library},
    };

    let ctx = acquire_shared_context(BackendMode::Auto).expect("d3d12 ctx");
    ctx.psos.wait_all_ready().expect("psos ready");
    let pso_refs: [&windows::Win32::Graphics::Direct3D12::ID3D12PipelineState; PSO_COUNT] =
        std::array::from_fn(|i| ctx.psos.try_get(i).expect("pso"));
    let payload = serialize_psos_to_library(&ctx.device, &pso_refs)
        .expect("d3d12 device supports pipeline library");
    let _ = try_load_psos_from_library(&ctx.device, &ctx.root_sig, &payload);
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let loaded =
            try_load_psos_from_library(&ctx.device, &ctx.root_sig, &payload).expect("load psos");
        std::hint::black_box(loaded.len());
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

#[cfg(target_os = "windows")]
#[doc(hidden)]
pub fn bench_modal_wm_size_nonblocking_us(iters: usize) -> f64 {
    use std::time::{Duration, Instant};

    use windows::Win32::{
        Foundation::{LPARAM, WPARAM},
        UI::WindowsAndMessaging::{SendMessageW, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_SIZE},
    };

    use crate::{
        platform::windows::window::Win32Window,
        runtime::types::{Dispatcher, WindowConfig},
    };

    let _isolation = HostIsolationGuard::enter();
    let cfg = WindowConfig {
        title: String::from("Kytrix Modal WM_SIZE Bench"),
        size: LogicalSize::new(px(640.0), px(480.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let win = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("hidden win");
    let hwnd = win.hwnd();
    unsafe {
        let _ = SendMessageW(hwnd, WM_ENTERSIZEMOVE, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for i in 0..n {
        let w = 640usize + (i % 64) * 4;
        let h = 480usize + (i % 64) * 3;
        let lp = LPARAM(((h << 16) | w) as isize);
        let t0 = Instant::now();
        unsafe {
            let _ = SendMessageW(hwnd, WM_SIZE, Some(WPARAM(0)), Some(lp));
        }
        samples.push(t0.elapsed());
    }
    unsafe {
        let _ = SendMessageW(hwnd, WM_EXITSIZEMOVE, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    drop(win);
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

#[doc(hidden)]
pub fn verify_startup_and_resize_gates() {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use crate::{
        animation::MotionTable,
        kit::{
            context::UiContext,
            icon::{Icon, IconName},
            surface::CanvasRoot,
        },
        platform::types::{ChromeLayout, Clipboard, PlatformHost},
        render::types::RendererBackend,
        runtime::{
            desktop::DesktopApp,
            types::{
                ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig,
                WindowDelegate,
            },
        },
        scene::DisplayList,
        style::LayoutStyle,
        text::{
            atlas::{AtlasKind, GlyphAtlas},
            shaper::{TextShaper, TextStyle, UnitGlyphMetrics},
        },
        theme::{TextRole, Theme},
    };

    DesktopApp::prewarm_gpu();

    let events: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
    let hold_flags: Rc<RefCell<Vec<bool>>> = Rc::new(RefCell::new(Vec::new()));

    struct OrderHost {
        disp: Dispatcher,
        events: Rc<RefCell<Vec<&'static str>>>,
        hold_flags: Rc<RefCell<Vec<bool>>>,
        step: u32,
        minimized_on_step: u32,
        pending_geom: Option<(LogicalSize, ScaleFactor)>,
        close_req: bool,
    }
    impl PlatformHost for OrderHost {
        fn size(&self) -> LogicalSize {
            LogicalSize::new(px(400.0), px(300.0))
        }
        fn scale_factor(&self) -> ScaleFactor {
            ScaleFactor::ONE
        }
        fn refresh_rate_hz(&self) -> f64 {
            60.0
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            self.minimized_on_step != 0 && self.step == self.minimized_on_step
        }
        fn close_requested(&self) -> bool {
            self.close_req
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn dispatcher(&self) -> Dispatcher {
            self.disp.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _: &str) -> Result<(), crate::error::PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _: &str) {}
        fn set_title(&mut self, _: &str) {}
        fn set_dark_mode(&mut self, _: bool) {}
        fn set_cursor(&mut self, _: crate::style::Cursor) {}
        fn set_chrome_layout(&mut self, _: ChromeLayout) {}
        fn sync_ime_state(&mut self, _: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, _: &mut Window) {}
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            if let Some((size, scale)) = self.pending_geom.take() {
                return vec![InputKind::WindowResized { size, scale }];
            }
            Vec::new()
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            Vec::new()
        }
        fn pump(&mut self) -> bool {
            self.step += 1;
            if self.step == 2 && self.minimized_on_step == 0 {
                self.pending_geom =
                    Some((LogicalSize::new(px(900.0), px(700.0)), ScaleFactor::ONE));
            }
            if self.step >= 4 {
                self.close_req = true;
            }
            true
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {
            self.close_req = true;
        }
        fn is_in_modal_loop(&self) -> bool {
            self.step == 2 && self.minimized_on_step == 0
        }
        fn pending_geometry(&self) -> Option<(LogicalSize, ScaleFactor)> {
            self.pending_geom
        }
        fn hold_before_input_sample(&mut self, _ewma: f64, will_reconfig: bool) {
            self.hold_flags.borrow_mut().push(will_reconfig);
        }
        fn reveal_after_first_present(&mut self) {
            self.events.borrow_mut().push("reveal");
        }
        fn wait_for_next_frame(&mut self, _: bool, _: f64) {}
    }

    struct OrderRenderer {
        events: Rc<RefCell<Vec<&'static str>>>,
        fail_first: bool,
    }
    impl RendererBackend for OrderRenderer {
        fn backend_name(&self) -> &'static str {
            "OrderMock"
        }
        fn completed_fence(&self) -> u64 {
            1
        }
        fn render_frame(
            &mut self,
            _: &DisplayList,
            _: &MotionTable,
            _: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.events.borrow_mut().push("render_frame");
            Ok(RenderStats {
                backend_name: "OrderMock",
                draw_calls: 1,
                ..Default::default()
            })
        }
        fn render_first_frame(
            &mut self,
            _: &DisplayList,
            _: &MotionTable,
            _: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.events.borrow_mut().push("render_first_frame");
            if self.fail_first {
                return Err(RenderError::Surface("injected first frame fail".into()));
            }
            Ok(RenderStats {
                backend_name: "OrderMock",
                draw_calls: 1,
                ..Default::default()
            })
        }
        fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
            width > 512 || height > 512
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Ok(RgbaImage {
                width: 1,
                height: 1,
                pixels: vec![0, 0, 0, 255],
            })
        }
    }

    struct OrderDelegate {
        events: Rc<RefCell<Vec<&'static str>>>,
        layout_hits: Rc<RefCell<u32>>,
        early_close: bool,
        animating: bool,
        mutate_on_tick: bool,
    }
    impl WindowDelegate for OrderDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {
            self.events.borrow_mut().push("mount");
            let mut ctx = UiContext::new(window, Theme::dark());
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            let _ = ctx.mount_text(
                root,
                "Startup Order Gate",
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
            let hits = Rc::clone(&self.layout_hits);
            ctx.window.on_layout_change(root, move |_, _| {
                *hits.borrow_mut() += 1;
            });
        }
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            false
        }
        fn tick(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.events.borrow_mut().push("tick");
            if self.mutate_on_tick {
                self.mutate_on_tick = false;
                window.set_clear_color(Color::hex(0x222226));
            }
            self.animating
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> crate::style::Cursor {
            crate::style::Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if self.early_close {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn shutdown(&mut self) {
            self.events.borrow_mut().push("shutdown");
        }
    }

    let cfg = WindowConfig {
        title: String::from("OrderTest"),
        size: LogicalSize::new(px(400.0), px(300.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    let layout_hits = Rc::new(RefCell::new(0u32));
    let mut host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::clone(&events),
        hold_flags: Rc::clone(&hold_flags),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let _ = host.set_clipboard_text("x");
    host.open_external_url("https://example.invalid");
    host.set_title("t");
    host.minimize();
    host.toggle_maximize();
    let mut del = OrderDelegate {
        events: Rc::clone(&events),
        layout_hits: Rc::clone(&layout_hits),
        early_close: false,
        animating: true,
        mutate_on_tick: false,
    };
    let ev_mk = Rc::clone(&events);
    DesktopApp::run_with_deferred_renderer(
        &mut host,
        &mut |_, _| {
            ev_mk.borrow_mut().push("make_renderer");
            let mut r = OrderRenderer {
                events: Rc::clone(&ev_mk),
                fail_first: false,
            };
            assert_eq!(r.backend_name(), "OrderMock");
            assert!(!r.will_reconfigure_on_resize(100, 100));
            assert!(r.will_reconfigure_on_resize(100, 600));
            assert!(r.readback().is_ok());
            Ok(r)
        },
        &cfg,
        &mut del,
    )
    .expect("deferred run");
    let seq = events.borrow().clone();
    let idx_mount = seq.iter().position(|&e| e == "mount").expect("mount");
    let idx_mk = seq
        .iter()
        .position(|&e| e == "make_renderer")
        .expect("make_renderer");
    let idx_first = seq
        .iter()
        .position(|&e| e == "render_first_frame")
        .expect("render_first_frame");
    let idx_reveal = seq.iter().position(|&e| e == "reveal").expect("reveal");
    assert!(idx_mount < idx_mk);
    assert!(idx_mk < idx_first);
    assert!(idx_first < idx_reveal);
    assert_eq!(seq.iter().filter(|&&e| e == "reveal").count(), 1);
    assert!(hold_flags.borrow().contains(&true));

    let early_events: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
    let mut early_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::clone(&early_events),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let mut early_del = OrderDelegate {
        events: Rc::clone(&early_events),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: true,
        animating: false,
        mutate_on_tick: false,
    };
    let early_ev_mk = Rc::clone(&early_events);
    DesktopApp::run_with_deferred_renderer_trim::<OrderRenderer>(
        &mut early_host,
        &mut |_, _| {
            Ok(OrderRenderer {
                events: Rc::clone(&early_ev_mk),
                fail_first: false,
            })
        },
        &cfg,
        &mut early_del,
        Duration::ZERO,
    )
    .expect("early close ok");
    assert!(early_events.borrow().contains(&"shutdown"));
    assert!(!early_events.borrow().contains(&"render_first_frame"));

    let min_events: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
    let mut unmin_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::clone(&min_events),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 1,
        pending_geom: None,
        close_req: false,
    };
    let mut unmin_del = OrderDelegate {
        events: Rc::clone(&min_events),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: false,
        animating: false,
        mutate_on_tick: false,
    };
    let min_ev_r = Rc::clone(&min_events);
    DesktopApp::run_with_deferred_renderer(
        &mut unmin_host,
        &mut |_, _| {
            Ok(OrderRenderer {
                events: Rc::clone(&min_ev_r),
                fail_first: false,
            })
        },
        &cfg,
        &mut unmin_del,
    )
    .expect("unmin run");
    assert_eq!(
        min_events
            .borrow()
            .iter()
            .filter(|&&e| e == "reveal")
            .count(),
        1
    );

    let mut mk_err_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::new(RefCell::new(Vec::new())),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let mut mk_err_del = OrderDelegate {
        events: Rc::new(RefCell::new(Vec::new())),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: false,
        animating: false,
        mutate_on_tick: false,
    };
    assert!(
        DesktopApp::run_with_deferred_renderer::<OrderRenderer>(
            &mut mk_err_host,
            &mut |_, _| Err(RenderError::NoAdapter),
            &cfg,
            &mut mk_err_del,
        )
        .is_err()
    );

    let mut mut_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::new(RefCell::new(Vec::new())),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let mut_events = Rc::clone(&mut_host.events);
    let mut mut_del = OrderDelegate {
        events: Rc::clone(&mut_events),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: false,
        animating: false,
        mutate_on_tick: true,
    };
    let mut_ev_r = Rc::clone(&mut_events);
    DesktopApp::run_with_deferred_renderer(
        &mut mut_host,
        &mut |_, _| {
            Ok(OrderRenderer {
                events: Rc::clone(&mut_ev_r),
                fail_first: false,
            })
        },
        &cfg,
        &mut mut_del,
    )
    .expect("mutated before frame 1 falls back to step_window");
    assert!(mut_events.borrow().contains(&"render_frame"));

    let mut fail_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::new(RefCell::new(Vec::new())),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let fail_events = Rc::clone(&fail_host.events);
    let mut fail_del = OrderDelegate {
        events: Rc::clone(&fail_events),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: false,
        animating: false,
        mutate_on_tick: false,
    };
    let fail_ev_r = Rc::clone(&fail_events);
    assert!(
        DesktopApp::run_with_deferred_renderer(
            &mut fail_host,
            &mut |_, _| {
                Ok(OrderRenderer {
                    events: Rc::clone(&fail_ev_r),
                    fail_first: true,
                })
            },
            &cfg,
            &mut fail_del,
        )
        .is_err()
    );

    let mut app_closed = crate::app::App::new();
    let wid_closed = app_closed.create_window("closed", cfg.size, ScaleFactor::ONE);
    let prep_closed = app_closed
        .prepare_first_frame(wid_closed, 0.0)
        .expect("prepared");
    assert!(app_closed.close_window(wid_closed));
    assert!(app_closed.prepare_first_frame(wid_closed, 0.0).is_none());
    let mut dummy_r = OrderRenderer {
        events: Rc::new(RefCell::new(Vec::new())),
        fail_first: false,
    };
    assert!(
        app_closed
            .submit_prepared_first_frame(wid_closed, 0.0, prep_closed, &mut dummy_r)
            .is_err()
    );

    let mut shaper = TextShaper::new();
    let style_sans = TextStyle::default();
    let _ = shaper.shape("BTC-USDT 98,432.50 永续合约", &[], &style_sans, None);
    let style_mono = TextStyle {
        family_role: crate::style::FontFamilyRole::Mono,
        ..Default::default()
    };
    let _ = shaper.shape("12345.6789", &[], &style_mono, None);
    let metrics = UnitGlyphMetrics::from_style(&style_sans);
    assert!(metrics.measure_unit_width("BTC 永续") > 0.0);
    #[cfg(target_os = "windows")]
    {
        assert!(
            !shaper.system_fonts_loaded(),
            "core ASCII/CJK/Mono shaping must not trigger full system font scan"
        );
        let custom_style = TextStyle {
            font_family: SmolStr::new_static("Times New Roman"),
            ..Default::default()
        };
        let _ = shaper.shape("Custom serif fallback", &[], &custom_style, None);
        assert!(shaper.system_fonts_loaded());

        let mut shaper_missing = TextShaper::new();
        let _ = shaper_missing.shape("Hello", &[], &style_sans, None);
        assert!(!shaper_missing.system_fonts_loaded());
        let _ = shaper_missing.shape("مرحبا بالعالم สวัสดี", &[], &style_sans, None);
        assert!(shaper_missing.system_fonts_loaded());
    }

    let mut atlas_check = GlyphAtlas::new(1024, 2);
    assert_eq!(atlas_check.page_used_height(0), None);
    let _ = atlas_check
        .alloc_upload(AtlasKind::Mask, 16, 16, 0, 0, &[255u8; 16 * 16 * 4])
        .expect("alloc glyph");
    let used_h = atlas_check.page_used_height(0).expect("used height");
    assert!(used_h > 0 && used_h <= 64);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let icon_win = headless
        .create_window(
            "icon-atlas-gate",
            LogicalSize::new(px(640.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("icon win");
    {
        let w = headless.window_mut(icon_win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row());
        for &name in IconName::ALL.iter().take(30) {
            let _ = Icon::new(name).size(px(16.0)).mount(&mut ctx, root);
        }
    }
    let icon_out = headless.step_window(icon_win, 16.0).expect("icon step");
    assert!(icon_out.did_render);
    assert!(
        icon_out.render_stats.draw_calls <= 4,
        "30 icons should batch into <=4 draw calls, got {}",
        icon_out.render_stats.draw_calls
    );

    #[cfg(target_os = "windows")]
    {
        use std::{
            path::{Path, PathBuf},
            sync::Arc,
        };

        use windows::{
            Win32::{
                Foundation::{DXGI_STATUS_OCCLUDED, HWND, LPARAM, S_OK, WPARAM},
                Graphics::{
                    Direct3D12::{
                        D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST, ID3D12Device1,
                    },
                    Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
                    Dxgi::DXGI_ERROR_DEVICE_REMOVED,
                },
                UI::WindowsAndMessaging::{SendMessageW, WM_GETOBJECT, WM_KILLFOCUS, WM_SETFOCUS},
            },
            core::Interface,
        };

        use crate::{
            platform::windows::{
                chrome::{
                    noop_first_reveal_flush, real_first_reveal_flush, replace_first_reveal_flush,
                },
                event_loop::compute_jit_sample_hold_ms,
                window::{
                    KYTRIX_CANVAS_BG_COLORREF, Win32Host, Win32Window, noop_reveal_window,
                    real_reveal_window, replace_reveal_window,
                },
            },
            render::d3d12::{
                bootstrap::{
                    PrewarmedRendererParts, join_bootstrap_if_running, prewarm_with,
                    take_prewarmed_parts,
                },
                device::{
                    SharedD3d12Context, acquire_shared_context, acquire_shared_context_direct,
                },
                memory::{
                    DescriptorTable, FrameRing, GpuMemoryTracker, SceneGpuBuffers,
                    create_committed_texture2d, fallback_rgba8_format,
                },
                pipeline::{
                    P_AMBIENT, P_CHART, PSO_COUNT, PsoBank, PsoSlotCell,
                    compile_indices_parallel_with, compute_pso_cache_digest,
                    create_all_pipelines_with, create_pso_bank_with_cache,
                    create_pso_bank_with_ops, decode_pso_cache_file, default_pso_cache_path,
                    device_supports_pipeline_library, encode_pso_cache_file, pipeline_err,
                    pso_cache_path_from_base, serialize_psos_to_library,
                    serialize_psos_to_library_with, try_load_psos_from_library,
                    try_load_psos_from_library_with, write_pso_cache_atomic,
                    write_pso_cache_atomic_with,
                },
                renderer::D3d12Renderer,
                swapchain::{compute_present_sync_interval, finish_dcomp_present_and_clear_first},
            },
            resources::{DecodedImage, ResourceId},
            scene::{TexQuad, TexSource},
            text::win_fonts::{
                build_targeted_font_context_from_paths, collect_family_paths_with,
                path_from_wide_buf, resolve_core_font_paths_for, resolve_core_font_paths_with,
                targeted_font_context_with,
            },
        };

        let [r, g, b, _] = Theme::dark().palette.canvas.to_srgb_u8();
        let expected_colorref = (u32::from(b) << 16) | (u32::from(g) << 8) | u32::from(r);
        assert_eq!(
            KYTRIX_CANVAS_BG_COLORREF, expected_colorref,
            "KYTRIX_CANVAS_BG_COLORREF must match Theme::dark().palette.canvas"
        );

        assert_eq!(compute_present_sync_interval(true, 1), 0);
        assert_eq!(compute_present_sync_interval(true, 2), 0);
        assert_eq!(compute_present_sync_interval(false, 1), 1);
        assert_eq!(compute_present_sync_interval(false, 2), 0);

        let modal_hold_60 = compute_jit_sample_hold_ms(60.0, 1.5, 0.2, true, false);
        assert!(modal_hold_60 > 8.0 && modal_hold_60 <= 12.1);
        let modal_hold_144 = compute_jit_sample_hold_ms(144.0, 1.5, 0.2, true, false);
        assert!(modal_hold_144 > 2.0 && modal_hold_144 < 5.5);
        assert_eq!(compute_jit_sample_hold_ms(60.0, 1.5, 0.2, true, true), 0.0);
        assert_eq!(compute_jit_sample_hold_ms(0.0, 1.5, 0.2, false, false), 0.0);
        assert_eq!(
            compute_jit_sample_hold_ms(f64::NAN, 1.5, 0.2, false, false),
            0.0
        );
        assert_eq!(
            compute_jit_sample_hold_ms(60.0, 20.0, 0.0, true, false),
            0.0
        );

        let _isolation = HostIsolationGuard::enter();

        let prev_flush = replace_first_reveal_flush(real_first_reveal_flush);
        real_first_reveal_flush();
        noop_first_reveal_flush();
        let _ = replace_first_reveal_flush(prev_flush);

        let win_a11y = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("a11y win");
        let hwnd_a11y = win_a11y.hwnd();
        assert!(!win_a11y.is_a11y_initialized());
        unsafe {
            let _ = SendMessageW(hwnd_a11y, WM_SETFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
            let _ = SendMessageW(hwnd_a11y, WM_KILLFOCUS, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert!(!win_a11y.is_a11y_initialized());
        unsafe {
            let _ = SendMessageW(
                hwnd_a11y,
                WM_GETOBJECT,
                Some(WPARAM(0)),
                Some(LPARAM(-25isize)),
            );
        }
        assert!(win_a11y.is_a11y_initialized());
        let prev_rev = replace_reveal_window(real_reveal_window);
        real_reveal_window(hwnd_a11y);
        noop_reveal_window(hwnd_a11y);
        let _ = replace_reveal_window(prev_rev);
        drop(win_a11y);

        let mut live_host = Win32Host::create(&cfg, true).expect("stealth live host");
        assert!(live_host.pending_geometry().is_none());
        live_host.reveal_after_first_present();
        let mut cloaked_val: u32 = 0;
        let _ = unsafe {
            DwmGetWindowAttribute(
                live_host.hwnd(),
                DWMWA_CLOAKED,
                (&raw mut cloaked_val).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        assert_ne!(
            cloaked_val, 0,
            "HostIsolationGuard stealth window must remain cloaked after reveal_after_first_present"
        );
        drop(live_host);

        assert_eq!(path_from_wide_buf(vec![b'a' as u16, 0]), PathBuf::from("a"));
        assert_eq!(path_from_wide_buf(vec![b'b' as u16]), PathBuf::from("b"));
        let mut fake_paths = Vec::new();
        collect_family_paths_with(
            3,
            &mut |i| match i {
                0 => None,
                _ => Some(PathBuf::from("C:\\Windows\\Fonts\\seg.ttf")),
            },
            &mut fake_paths,
        );
        assert_eq!(fake_paths.len(), 1);
        assert!(resolve_core_font_paths_with(&["Segoe UI"], &mut || None).is_empty());

        let core_paths = resolve_core_font_paths_for(&["Segoe UI", "NonExistentKytrixFamily12345"]);
        assert!(!core_paths.is_empty());
        assert!(build_targeted_font_context_from_paths(&[]).is_none());
        assert!(
            build_targeted_font_context_from_paths(&[PathBuf::from(
                "C:\\NonExistent\\kytrix_missing_font.ttf"
            )])
            .is_none()
        );
        let built_fc =
            build_targeted_font_context_from_paths(&core_paths).expect("targeted font ctx");
        let mut make_fallback = || built_fc.clone();
        let (_, sys_hit) = targeted_font_context_with(Some(&built_fc), &mut make_fallback);
        assert!(!sys_hit);
        let (_, sys_miss) = targeted_font_context_with(None, &mut make_fallback);
        assert!(sys_miss);

        let mut wait_needed = false;
        let mut commit_pending = true;
        let mut first_present = true;
        let mut committed = 0u32;
        assert!(
            finish_dcomp_present_and_clear_first(
                &mut wait_needed,
                &mut commit_pending,
                &mut first_present,
                S_OK,
                &mut || committed += 1,
            )
            .expect("ok present")
        );
        assert!(!first_present && committed == 1);
        first_present = true;
        assert!(
            !finish_dcomp_present_and_clear_first(
                &mut wait_needed,
                &mut commit_pending,
                &mut first_present,
                DXGI_STATUS_OCCLUDED,
                &mut || committed += 1,
            )
            .expect("occluded")
        );
        assert!(first_present);
        assert!(
            finish_dcomp_present_and_clear_first(
                &mut wait_needed,
                &mut commit_pending,
                &mut first_present,
                DXGI_ERROR_DEVICE_REMOVED,
                &mut || committed += 1,
            )
            .is_err()
        );

        let ctx_hw = acquire_shared_context(BackendMode::Auto).expect("auto ctx");
        let digest = compute_pso_cache_digest(ctx_hw.adapter_key);
        let enc = encode_pso_cache_file(&digest, b"payload");
        assert_eq!(decode_pso_cache_file(&enc, &digest), Some(&b"payload"[..]));
        assert_eq!(decode_pso_cache_file(b"short", &digest), None);
        let mut bad_magic = enc.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_pso_cache_file(&bad_magic, &digest), None);
        let mut bad_digest = digest;
        bad_digest[0] ^= 0xFF;
        assert_eq!(decode_pso_cache_file(&enc, &bad_digest), None);
        assert!(default_pso_cache_path().is_some());
        assert!(pso_cache_path_from_base(None).is_none());
        assert!(pso_cache_path_from_base(Some(PathBuf::from("C:\\Tmp"))).is_some());

        let tmp_dir = std::env::temp_dir().join(format!("kytrix_pso_test_{}", std::process::id()));
        let cache_file = tmp_dir.join("cache").join("pso.bin");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let cold_bank = create_pso_bank_with_cache(
            &ctx_hw.device,
            &ctx_hw.root_sig,
            ctx_hw.adapter_key,
            Some(cache_file.clone()),
        )
        .expect("cold bank");
        assert!(!cold_bank.cache_hit());
        assert!(cold_bank.is_ready(P_AMBIENT));
        assert!(cold_bank.try_get(P_CHART).is_ok());
        cold_bank.wait_all_ready().expect("bg wait");
        assert!(device_supports_pipeline_library(&ctx_hw.device));
        assert!(cache_file.is_file());
        let warm_bank = create_pso_bank_with_cache(
            &ctx_hw.device,
            &ctx_hw.root_sig,
            ctx_hw.adapter_key,
            Some(cache_file.clone()),
        )
        .expect("warm bank");
        assert!(warm_bank.cache_hit());
        assert!(warm_bank.is_ready(P_CHART));

        let pso_refs: [&windows::Win32::Graphics::Direct3D12::ID3D12PipelineState; PSO_COUNT] =
            std::array::from_fn(|i| warm_bank.try_get(i).expect("pso"));
        let serialized = serialize_psos_to_library(&ctx_hw.device, &pso_refs).expect("serialize");
        assert!(
            try_load_psos_from_library(&ctx_hw.device, &ctx_hw.root_sig, &serialized).is_some()
        );
        assert!(try_load_psos_from_library(&ctx_hw.device, &ctx_hw.root_sig, &[]).is_none());
        assert!(
            try_load_psos_from_library(&ctx_hw.device, &ctx_hw.root_sig, &[1, 2, 3, 4]).is_none()
        );
        let dev1: ID3D12Device1 = ctx_hw.device.cast().expect("dev1");
        let mut load_none = |_lib: &_, _i: usize, _n: _| None;
        assert!(
            try_load_psos_from_library_with(false, b"x", &mut |_| None, &mut load_none).is_none()
        );
        assert!(
            try_load_psos_from_library_with(
                true,
                &serialized,
                &mut |b| unsafe { dev1.CreatePipelineLibrary(b) }.ok(),
                &mut load_none,
            )
            .is_none()
        );
        assert!(
            serialize_psos_to_library_with(
                false,
                &mut || None,
                &mut |_, _, _| false,
                &mut |_, _| false,
            )
            .is_none()
        );
        assert!(
            serialize_psos_to_library_with(
                true,
                &mut || None,
                &mut |_, _, _| false,
                &mut |_, _| false,
            )
            .is_none()
        );
        assert!(
            serialize_psos_to_library_with(
                true,
                &mut || unsafe { dev1.CreatePipelineLibrary(&[]) }.ok(),
                &mut |_, _, _| false,
                &mut |_, _| false,
            )
            .is_none()
        );
        assert!(
            serialize_psos_to_library_with(
                true,
                &mut || unsafe { dev1.CreatePipelineLibrary(&[]) }.ok(),
                &mut |_, _, _| true,
                &mut |_, _| false,
            )
            .is_none()
        );
        fn empty_compile(
            _: &[usize],
        ) -> Result<
            Vec<(
                usize,
                windows::Win32::Graphics::Direct3D12::ID3D12PipelineState,
            )>,
            RenderError,
        > {
            Ok(Vec::new())
        }
        assert!(
            compile_indices_parallel_with(&[0], &|_| Err(RenderError::DeviceInit(
                "injected compile fail".into()
            )))
            .is_err()
        );
        assert!(
            create_pso_bank_with_ops(
                &ctx_hw.device,
                &ctx_hw.root_sig,
                ctx_hw.adapter_key,
                None,
                &mut |_| Err(RenderError::DeviceInit("tier a fail".into())),
                Box::new(empty_compile),
            )
            .is_err()
        );
        let bg_fail_bank = create_pso_bank_with_ops(
            &ctx_hw.device,
            &ctx_hw.root_sig,
            ctx_hw.adapter_key,
            None,
            &mut empty_compile,
            Box::new(|_| Err(RenderError::DeviceInit("tier b fail".into()))),
        )
        .expect("bank created before bg fails");
        assert!(bg_fail_bank.wait_all_ready().is_err());

        for fail_step in 0..=4u8 {
            let p = if fail_step == 4 {
                Path::new("")
            } else {
                Path::new("C:\\Tmp\\cache.bin")
            };
            let res = write_pso_cache_atomic_with(
                p,
                b"ok",
                &mut |_| {
                    if fail_step == 0 {
                        Err(std::io::Error::other("mkdir"))
                    } else {
                        Ok(())
                    }
                },
                &mut |_, _| {
                    if fail_step == 1 {
                        Err(std::io::Error::other("write"))
                    } else {
                        Ok(())
                    }
                },
                &mut |_, _| {
                    if fail_step == 2 {
                        Err(std::io::Error::other("rename"))
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(res.is_ok(), fail_step >= 3);
        }

        let all_psos = create_all_pipelines_with(&ctx_hw.root_sig, &mut |desc| {
            unsafe { ctx_hw.device.CreateGraphicsPipelineState(desc) }.map_err(pipeline_err)
        })
        .expect("all 9");
        let ready_bank = PsoBank::from_ready(all_psos, false);
        assert!(!ready_bank.cache_hit());
        let err_slots = Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
        let err_bank = PsoBank::from_split(
            err_slots,
            std::thread::spawn(|| Err(RenderError::DeviceInit("injected bg fail".into()))),
        );
        assert!(err_bank.try_get(P_CHART).is_err());
        assert!(err_bank.wait_all_ready().is_err());
        let empty_slots = Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
        let empty_bank = PsoBank::from_split(empty_slots, std::thread::spawn(|| Ok(())));
        assert!(empty_bank.try_get(P_CHART).is_err());
        assert!(write_pso_cache_atomic(&cache_file, b"ok").is_ok());
        let _ = std::fs::remove_dir_all(&tmp_dir);

        fn acquire_auto_direct() -> Result<Arc<SharedD3d12Context>, RenderError> {
            acquire_shared_context_direct(BackendMode::Auto)
        }
        join_bootstrap_if_running();
        let _ = take_prewarmed_parts(&ctx_hw);
        let _ = prewarm_with(|| Err(RenderError::NoAdapter));
        join_bootstrap_if_running();
        assert!(prewarm_with(acquire_auto_direct));
        assert!(!prewarm_with(acquire_auto_direct));
        let ctx_sw = acquire_shared_context(BackendMode::Software).expect("sw ctx");
        assert!(take_prewarmed_parts(&ctx_sw).is_none());
        let _ = PrewarmedRendererParts::build(Arc::clone(&ctx_sw)).expect("parts build");
        for fail_at in 0..=5u8 {
            let tr = Arc::new(GpuMemoryTracker::default());
            let res = PrewarmedRendererParts::build_with(
                Arc::clone(&ctx_sw),
                tr,
                &mut |d| {
                    if fail_at == 0 {
                        Err(RenderError::DeviceInit("desc".into()))
                    } else {
                        DescriptorTable::new(d)
                    }
                },
                &mut |d, t| {
                    if fail_at == 1 {
                        Err(RenderError::DeviceInit("ring".into()))
                    } else {
                        FrameRing::new(d, t)
                    }
                },
                &mut |d, t| {
                    if fail_at == 2 {
                        Err(RenderError::DeviceInit("fb".into()))
                    } else {
                        create_committed_texture2d(
                            d,
                            t,
                            1,
                            1,
                            fallback_rgba8_format(),
                            D3D12_RESOURCE_FLAG_NONE,
                            D3D12_RESOURCE_STATE_COPY_DEST,
                            None,
                        )
                    }
                },
                &mut |d, t, desc| {
                    if fail_at == 3 {
                        Err(RenderError::DeviceInit("scene".into()))
                    } else {
                        SceneGpuBuffers::new(d, t, desc)
                    }
                },
                &mut |desc| {
                    if fail_at == 4 {
                        Err(RenderError::DeviceInit("srv".into()))
                    } else {
                        desc.alloc_persistent_srv(0)
                    }
                },
            );
            assert_eq!(res.is_ok(), fail_at == 5);
        }
        assert!(
            D3d12Renderer::new_for_win32_window_with_ctx(
                Err(RenderError::NoAdapter),
                HWND::default(),
                cfg.size,
                ScaleFactor::ONE,
            )
            .is_err()
        );
        let win_pre = Win32Window::create_hidden(&cfg, Dispatcher::new()).expect("pre win");
        let mut r_pre = D3d12Renderer::new_for_win32_window(
            win_pre.hwnd(),
            cfg.size,
            ScaleFactor::ONE,
            BackendMode::Auto,
        )
        .expect("prewarmed win32 renderer");
        assert!(!r_pre.will_reconfigure_on_resize(200, 200));
        assert!(r_pre.will_reconfigure_on_resize(4096, 4096));
        let mut dl_first = DisplayList::default();
        dl_first.reset([400, 300], Theme::dark().palette.canvas);
        let mut atlas_first = GlyphAtlas::default();
        let first_stats = r_pre
            .render_first_frame(&dl_first, &MotionTable::default(), &mut atlas_first)
            .expect("first frame");
        assert!(!first_stats.skipped);
        assert_eq!(r_pre.upload_arena_realloc_count(), 0);
        drop(r_pre);
        drop(win_pre);

        assert!(prewarm_with(acquire_auto_direct));
        assert!(
            D3d12Renderer::new_for_win32_window(
                HWND::default(),
                cfg.size,
                ScaleFactor::ONE,
                BackendMode::Auto,
            )
            .is_err()
        );

        let bad_pso_ctx = Arc::new(SharedD3d12Context {
            factory: ctx_hw.factory.clone(),
            device: ctx_hw.device.clone(),
            queue: ctx_hw.queue.clone(),
            root_sig: ctx_hw.root_sig.clone(),
            psos: PsoBank::from_split(
                Arc::new(std::array::from_fn(|_| PsoSlotCell::new())),
                std::thread::spawn(|| Err(RenderError::DeviceInit("bad pso ctx".into()))),
            ),
            backend_label: "D3D12-BadPso",
            timestamp_freq: ctx_hw.timestamp_freq,
            adapter_key: ctx_hw.adapter_key,
        });
        let mut r_bad_pso = D3d12Renderer::build_with_context(Ok(bad_pso_ctx), &mut |_, _, _| {
            Ok((None, Some((64, 64, 64, 64))))
        })
        .expect("bad pso renderer");
        assert!(
            r_bad_pso
                .render_frame(&dl_first, &MotionTable::default(), &mut atlas_first)
                .is_err()
        );
        assert!(
            r_bad_pso
                .render_first_frame(&dl_first, &MotionTable::default(), &mut atlas_first)
                .is_err()
        );

        let mut r_ded_fault =
            D3d12Renderer::new_headless(64, 64, BackendMode::Auto).expect("ded fault r");
        let _ = r_ded_fault
            .render_frame(&dl_first, &MotionTable::default(), &mut atlas_first)
            .expect("warm fallback");
        let mut dl_big_img = DisplayList::default();
        dl_big_img.reset([64, 64], Theme::dark().palette.canvas);
        dl_big_img.generation = 77;
        dl_big_img.images.push((
            ResourceId(99_001),
            Arc::new(DecodedImage::from_srgb_rgba8(
                1024,
                1024,
                vec![128u8; 1024 * 1024 * 4],
            )),
        ));
        for fail_op in 1..=3u64 {
            r_ded_fault.tracker_ref().set_fail_on_op(fail_op);
            assert!(
                r_ded_fault
                    .render_frame(&dl_big_img, &MotionTable::default(), &mut atlas_first)
                    .is_err()
            );
            unsafe {
                let _ = r_ded_fault.ring_mut().cmd_list.Close();
            }
        }
        r_ded_fault.tracker_ref().set_fail_on_op(0);
        while r_ded_fault
            .descriptors_mut()
            .alloc_persistent_srv(0)
            .is_ok()
        {}
        assert!(
            r_ded_fault
                .render_frame(&dl_big_img, &MotionTable::default(), &mut atlas_first)
                .is_err()
        );
        unsafe {
            let _ = r_ded_fault.ring_mut().cmd_list.Close();
        }

        let mut r_img = D3d12Renderer::new_headless(256, 256, BackendMode::Auto).expect("img r");
        let mut dl_atlas = DisplayList::default();
        dl_atlas.reset([256, 256], Theme::dark().palette.canvas);
        dl_atlas.generation = 1;
        let red_tile = Arc::new(DecodedImage::from_srgb_rgba8(
            128,
            128,
            [255u8, 0, 0, 255].repeat(128 * 128),
        ));
        for i in 0..12u32 {
            dl_atlas
                .images
                .push((ResourceId(30_000 + i), Arc::clone(&red_tile)));
            dl_atlas.emit_tex_quad(
                TexQuad {
                    rect: [(i * 16) as f32, 0.0, 16.0, 16.0],
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color: Color::WHITE.to_premul_linear(),
                    radii: [0.0; 4],
                    meta: [0, 0, TexQuad::MODE_IMAGE, 0],
                },
                TexSource::Image(i),
            );
        }
        let big_tile = Arc::new(DecodedImage::from_srgb_rgba8(
            160,
            160,
            [0u8, 255, 0, 255].repeat(160 * 160),
        ));
        dl_atlas
            .images
            .push((ResourceId(40_000), Arc::clone(&big_tile)));
        dl_atlas.emit_tex_quad(
            TexQuad {
                rect: [0.0, 32.0, 32.0, 32.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: Color::WHITE.to_premul_linear(),
                radii: [0.0; 4],
                meta: [0, 0, TexQuad::MODE_IMAGE, 0],
            },
            TexSource::Image(12),
        );
        let _ = r_img
            .render_frame(&dl_atlas, &MotionTable::default(), &mut atlas_first)
            .expect("multi-page atlas + dedicated");
        assert!(r_img.image_atlas_page_count() >= 2);
        let rb_img = r_img.readback().expect("readback");
        let p_red = rb_img.pixel_at(8, 8);
        let p_green = rb_img.pixel_at(16, 48);
        assert!(p_red[0] > 200 && p_red[1] < 20);
        assert!(p_green[1] > 200 && p_green[0] < 20);

        let mut dl_evict = DisplayList::default();
        dl_evict.reset([256, 256], Theme::dark().palette.canvas);
        dl_evict.generation = 2;
        let px1 = Arc::new(DecodedImage::from_srgb_rgba8(
            1,
            1,
            vec![255, 255, 255, 255],
        ));
        for i in 0..515u32 {
            dl_evict
                .images
                .push((ResourceId(50_000 + i), Arc::clone(&px1)));
        }
        let _ = r_img
            .render_frame(&dl_evict, &MotionTable::default(), &mut atlas_first)
            .expect("evict both dedicated and atlas");
        let _ = r_img
            .render_frame(&dl_evict, &MotionTable::default(), &mut atlas_first)
            .expect("recycle retired image allocs");
    }
}

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn verify_metal_backend_and_seams() {
    use std::{
        collections::VecDeque,
        path::PathBuf,
        sync::{Arc, Mutex as StdMutex},
    };

    use bytes::Bytes;
    use objc2::rc::Retained;
    use objc2_core_foundation::CGSize;
    use objc2_metal::{
        MTLBuffer, MTLCommandBuffer, MTLCommandQueue, MTLDevice, MTLPixelFormat,
        MTLResourceOptions, MTLTextureUsage,
    };
    use objc2_quartz_core::CAMetalLayer;

    use crate::{
        animation::{MotionTable, NodeMotionSnapshot},
        chart::{GpuChartGlow, GpuChartVertex, TessellatedChart},
        math::{Affine2D, Vec2},
        render::{
            capacity::{AUX_TARGET_QUANTUM, surface_err},
            metal::{
                bootstrap::{
                    PrewarmedRendererParts, join_bootstrap_if_running, prewarm_default_metal,
                    prewarm_with, take_prewarmed_parts,
                },
                device::{
                    SharedMetalContext, acquire_context_slot, acquire_shared_context,
                    acquire_shared_context_direct, create_command_queue_with, create_context_with,
                    create_context_with_ops, create_linear_sampler, create_linear_sampler_with,
                    evict_shared_context, is_context_alive, open_system_device_with,
                    select_device_from_list, select_device_with,
                },
                memory::{
                    FrameRing, FrameUploadArena, GpuMemoryTracker, MAX_SURFACE_DIM, SceneBuffer,
                    SceneGpuBuffers, begin_frame_cmd_with, checked_rgba8_upload_layout,
                    create_buffer, create_buffer_with, create_private_texture2d,
                    create_shared_event_with, create_texture2d_with, fallback_rgba8_format,
                    submit_cmd_buf_with,
                },
                pipeline::{
                    P_CHART, P_QUAD, PSO_COUNT, PsoBank, PsoSlotCell, build_pipeline_descriptor,
                    compile_indices_parallel_with, compile_library, compile_pso_from_descriptor,
                    compile_tier_psos_with, compute_pso_cache_digest, create_all_pipelines_with,
                    create_pso_bank_with_cache, create_pso_bank_with_ops, default_pso_cache_path,
                    hex_digest, macos_build_version, open_or_create_binary_archive_with,
                    pipeline_err, populate_and_serialize_binary_archive_with,
                    pso_cache_path_from_home, serialize_binary_archive_atomic,
                    serialize_binary_archive_atomic_with, tier_a_source, tier_b_source,
                },
                presenter::{
                    DisplayLinkDrawableSlot, MetalPresenter, QueuedMetalDrawable,
                    commit_and_present_with,
                },
                renderer::{MetalRenderer, backdrop_world_rect, expand_rect_over_backdrops},
            },
            types::{RenderDamage, RendererBackend},
        },
        resources::{DecodedImage, ResourceId},
        scene::{
            BackdropBlurItem, ChartDrawItem, DisplayList, EffectQuad, GpuAmbientBackdrop,
            GpuBrandLoader, GpuClipEntry, TexQuad, TexSource,
        },
        style::{LayoutStyle, VisualStyle},
        text::atlas::GlyphAtlas,
        theme::Theme,
    };

    fn err_no_adapter<T>() -> Result<T, RenderError> {
        Err(RenderError::NoAdapter)
    }
    fn make_1x1_tex(
        d: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        t: &Arc<GpuMemoryTracker>,
    ) -> Result<crate::render::metal::memory::TrackedTexture, RenderError> {
        create_private_texture2d(
            d,
            t,
            1,
            1,
            fallback_rgba8_format(),
            MTLTextureUsage::ShaderRead,
        )
    }
    fn make_ring_ctx(
        c: &Arc<SharedMetalContext>,
        t: &Arc<GpuMemoryTracker>,
    ) -> Result<FrameRing, RenderError> {
        FrameRing::new(&c.device, t)
    }
    fn make_tex_ctx(
        c: &Arc<SharedMetalContext>,
        t: &Arc<GpuMemoryTracker>,
    ) -> Result<crate::render::metal::memory::TrackedTexture, RenderError> {
        make_1x1_tex(&c.device, t)
    }
    fn dummy_psos(
        _: &Retained<objc2::runtime::ProtocolObject<dyn MTLDevice>>,
        _: &str,
        _: bool,
    ) -> Result<PsoBank, RenderError> {
        Err(RenderError::NoAdapter)
    }
    fn dummy_pres_init(
        _: &Arc<SharedMetalContext>,
        _: &Arc<GpuMemoryTracker>,
    ) -> Result<(Option<MetalPresenter>, Option<(u32, u32, u32, u32)>), RenderError> {
        Err(RenderError::NoAdapter)
    }

    fn fail_acquire_ctx() -> Result<Arc<SharedMetalContext>, RenderError> {
        Err(RenderError::NoAdapter)
    }
    fn fail_frame_ring(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &Arc<GpuMemoryTracker>,
    ) -> Result<FrameRing, RenderError> {
        Err(RenderError::NoAdapter)
    }
    fn fail_fallback_tex(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &Arc<GpuMemoryTracker>,
    ) -> Result<crate::render::metal::memory::TrackedTexture, RenderError> {
        Err(RenderError::NoAdapter)
    }
    fn fail_mem_pool(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &Arc<GpuMemoryTracker>,
        _: bool,
    ) -> Result<SceneGpuBuffers, RenderError> {
        Err(RenderError::NoAdapter)
    }
    fn noop_cb(_: &objc2::runtime::ProtocolObject<dyn MTLCommandBuffer>) {}
    fn acquire_shared_auto_fn() -> Result<Arc<SharedMetalContext>, RenderError> {
        acquire_shared_context(BackendMode::Auto)
    }
    let _ = prewarm_with(fail_acquire_ctx);
    join_bootstrap_if_running();
    let _ = prewarm_with(acquire_shared_auto_fn);
    join_bootstrap_if_running();
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");
    let pre_layer = CAMetalLayer::new();
    let _ = MetalRenderer::new_for_layer_with_ctx(
        Ok(Arc::clone(&ctx)),
        pre_layer,
        LogicalSize::new(px(64.0), px(64.0)),
        ScaleFactor::ONE,
        None,
    )
    .expect("consume prewarmed");

    prewarm_default_metal();
    join_bootstrap_if_running();
    assert!(!prewarm_with(fail_acquire_ctx));

    assert!(is_context_alive(&ctx));
    let _ = PrewarmedRendererParts::build(Arc::clone(&ctx)).expect("build parts");
    let tr_boot = Arc::new(GpuMemoryTracker::default());
    assert!(
        PrewarmedRendererParts::build_with(
            Arc::clone(&ctx),
            Arc::clone(&tr_boot),
            &mut fail_frame_ring,
            &mut fail_fallback_tex,
            &mut fail_mem_pool,
        )
        .is_err()
    );
    assert!(
        PrewarmedRendererParts::build_with(
            Arc::clone(&ctx),
            Arc::clone(&tr_boot),
            &mut FrameRing::new,
            &mut fail_fallback_tex,
            &mut fail_mem_pool,
        )
        .is_err()
    );
    assert!(
        PrewarmedRendererParts::build_with(
            Arc::clone(&ctx),
            Arc::clone(&tr_boot),
            &mut FrameRing::new,
            &mut make_1x1_tex,
            &mut fail_mem_pool,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::new_for_layer_with_ctx(
            Err(RenderError::NoAdapter),
            CAMetalLayer::new(),
            LogicalSize::new(px(32.0), px(32.0)),
            ScaleFactor::ONE,
            None,
        )
        .is_err()
    );

    assert!(select_device_from_list(&[], false).is_none());
    assert!(select_device_from_list(&[], true).is_none());
    let dev_slice = [Retained::clone(&ctx.device)];
    assert!(select_device_from_list(&dev_slice, false).is_some());
    assert!(select_device_from_list(&dev_slice, true).is_some());
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct SynthDev(u8, bool, bool);
    fn synth_lp(d: &SynthDev) -> bool {
        d.1
    }
    fn synth_hl(d: &SynthDev) -> bool {
        d.2
    }
    assert_eq!(
        select_device_with::<SynthDev>(&[], true, &mut synth_lp, &mut synth_hl),
        None
    );
    assert_eq!(
        select_device_with::<SynthDev>(&[], false, &mut synth_lp, &mut synth_hl),
        None
    );
    let sw_lp = [SynthDev(1, false, false), SynthDev(2, true, false)];
    assert_eq!(
        select_device_with(&sw_lp, true, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(2, true, false))
    );
    let sw_hl = [SynthDev(1, false, false), SynthDev(2, false, true)];
    assert_eq!(
        select_device_with(&sw_hl, true, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(2, false, true))
    );
    let sw_fb = [SynthDev(1, false, false)];
    assert_eq!(
        select_device_with(&sw_fb, true, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(1, false, false))
    );
    let hw_best = [
        SynthDev(1, false, true),
        SynthDev(2, true, false),
        SynthDev(3, false, false),
    ];
    assert_eq!(
        select_device_with(&hw_best, false, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(3, false, false))
    );
    let hw_lp = [SynthDev(1, false, true), SynthDev(2, true, false)];
    assert_eq!(
        select_device_with(&hw_lp, false, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(2, true, false))
    );
    let hw_fb = [SynthDev(1, true, true)];
    assert_eq!(
        select_device_with(&hw_fb, false, &mut synth_lp, &mut synth_hl),
        Some(SynthDev(1, true, true))
    );
    assert!(open_system_device_with(false, &mut Vec::new, &mut || None).is_err());
    assert!(
        open_system_device_with(false, &mut Vec::new, &mut || Some(Retained::clone(
            &ctx.device
        )),)
        .is_ok()
    );
    assert!(
        open_system_device_with(
            false,
            &mut || vec![Retained::clone(&ctx.device)],
            &mut || None,
        )
        .is_ok()
    );
    assert!(
        open_system_device_with(
            true,
            &mut || vec![Retained::clone(&ctx.device)],
            &mut || None,
        )
        .is_ok()
    );
    assert!(
        open_system_device_with(true, &mut Vec::new, &mut || Some(Retained::clone(
            &ctx.device
        )))
        .is_ok()
    );
    assert!(create_linear_sampler(&ctx.device).is_ok());
    assert!(create_linear_sampler_with(&ctx.device, &mut |_, _| None).is_err());
    assert!(create_command_queue_with(&ctx.device, &mut |_| None).is_err());
    assert!(create_command_queue_with(&ctx.device, &mut |d| d.newCommandQueue()).is_ok());

    assert!(
        create_context_with(BackendMode::Hardware, &mut |_| Err(RenderError::NoAdapter)).is_err()
    );
    assert!(
        create_context_with_ops(
            BackendMode::Hardware,
            &mut |_| Ok(Retained::clone(&ctx.device)),
            &mut |_| err_no_adapter(),
            &mut create_linear_sampler,
            &mut dummy_psos,
        )
        .is_err()
    );
    assert!(
        create_context_with_ops(
            BackendMode::Hardware,
            &mut |_| Ok(Retained::clone(&ctx.device)),
            &mut |d| d.newCommandQueue().ok_or(RenderError::NoAdapter),
            &mut |_| err_no_adapter(),
            &mut dummy_psos,
        )
        .is_err()
    );
    assert!(
        create_context_with_ops(
            BackendMode::Hardware,
            &mut |_| Ok(Retained::clone(&ctx.device)),
            &mut |d| d.newCommandQueue().ok_or(RenderError::NoAdapter),
            &mut create_linear_sampler,
            &mut dummy_psos,
        )
        .is_err()
    );
    let sw_ctx = create_context_with(BackendMode::Software, &mut |_| {
        Ok(Retained::clone(&ctx.device))
    })
    .expect("sw ctx");
    assert_eq!(sw_ctx.backend_label, "Metal(Software)");

    let mut empty_slot: Option<Arc<SharedMetalContext>> = None;
    assert!(acquire_context_slot(&mut empty_slot, &mut |_| true, &mut err_no_adapter).is_err());
    let mut slot: Option<Arc<SharedMetalContext>> = None;
    let mut alive_calls = 0usize;
    let first = acquire_context_slot(&mut slot, &mut |_| true, &mut || Ok(Arc::clone(&ctx)))
        .expect("slot init");
    let second = acquire_context_slot(
        &mut slot,
        &mut |_| {
            alive_calls += 1;
            alive_calls == 1
        },
        &mut err_no_adapter,
    )
    .expect("slot hit");
    assert!(Arc::ptr_eq(&first, &second));
    let third = acquire_context_slot(&mut slot, &mut |_| false, &mut || Ok(Arc::clone(&sw_ctx)))
        .expect("slot replace");
    assert!(Arc::ptr_eq(&third, &sw_ctx));
    evict_shared_context(&ctx);
    let reacquired = acquire_shared_context_direct(BackendMode::Auto).expect("reacquire");
    evict_shared_context(&reacquired);
    let _ = acquire_shared_context(BackendMode::Auto).expect("auto after evict");

    let tr = Arc::new(GpuMemoryTracker::default());
    tr.set_fail_on_op(1);
    assert!(create_buffer_with(&tr, 64, &mut |_| None).is_err());
    assert!(create_buffer_with(&tr, 64, &mut |_| None).is_err());
    tr.set_fail_on_op(1);
    assert!(create_texture2d_with(&tr, &mut || None).is_err());
    assert!(create_texture2d_with(&tr, &mut || None).is_err());

    assert!(checked_rgba8_upload_layout(0, 4, 0).is_err());
    assert!(checked_rgba8_upload_layout(4, 0, 0).is_err());
    assert!(checked_rgba8_upload_layout(MAX_SURFACE_DIM + 1, 1, 0).is_err());
    assert!(checked_rgba8_upload_layout(1, MAX_SURFACE_DIM + 1, 0).is_err());
    assert!(checked_rgba8_upload_layout(2, 2, 4).is_err());
    assert!(checked_rgba8_upload_layout(u32::MAX, 4, 0).is_err());
    assert!(checked_rgba8_upload_layout(2, 2, 16).is_ok());

    let mut arena = FrameUploadArena::new(&ctx.device, &tr, 1024).expect("arena");
    let mut retired = Vec::new();
    let _ = arena
        .write_bytes(&ctx.device, &tr, &mut retired, 16, &[])
        .expect("empty write");
    let big_bytes = vec![7u8; (3 * 1024 * 1024) as usize];
    let _ = arena
        .write_bytes(&ctx.device, &tr, &mut retired, 16, &big_bytes)
        .expect("grow write");
    assert!(arena.realloc_count() >= 1);
    arena.reset();
    let _ = arena
        .reserve_structured::<[f32; 4]>(&ctx.device, &tr, &mut retired, 4)
        .expect("reserve");
    tr.set_fail_on_op(1);
    assert!(
        arena
            .write_bytes(&ctx.device, &tr, &mut retired, 16, &[1u8; 4])
            .is_err()
    );
    tr.set_fail_on_op(2);
    assert!(
        arena
            .write_bytes(
                &ctx.device,
                &tr,
                &mut retired,
                16,
                &vec![2u8; 8 * 1024 * 1024]
            )
            .is_err()
    );
    tr.set_fail_on_op(1);
    assert!(
        arena
            .reserve_structured::<[f32; 4]>(&ctx.device, &tr, &mut retired, 2)
            .is_err()
    );
    assert!(
        arena
            .alloc_rgba8_upload(&ctx.device, &tr, &mut retired, 0, 0, &[])
            .is_err()
    );
    tr.set_fail_on_op(1);
    assert!(
        arena
            .alloc_rgba8_upload(&ctx.device, &tr, &mut retired, 1, 1, &[0u8; 4])
            .is_err()
    );
    tr.set_fail_on_op(0);
    drop(retired);

    tr.set_fail_on_op(1);
    assert!(SceneGpuBuffers::new(&ctx.device, &tr, false).is_err());
    tr.set_fail_on_op(0);

    for uma in [true, false] {
        tr.set_fail_on_op(1);
        assert!(SceneBuffer::new(&ctx.device, &tr, 128, uma).is_err());
        tr.set_fail_on_op(0);
        let mut sb = SceneBuffer::new(&ctx.device, &tr, 128, uma).expect("scene buf");
        let _ = sb.active_buffer();
        let mut copies = Vec::new();
        let mut ret = Vec::new();
        sb.upload_bytes(&ctx.device, &tr, 0, &mut arena, &mut ret, &mut copies, &[])
            .expect("empty upload");
        let grow = vec![3u8; 2048];
        tr.set_fail_on_op(1);
        assert!(
            sb.upload_bytes(
                &ctx.device,
                &tr,
                0,
                &mut arena,
                &mut ret,
                &mut copies,
                &grow,
            )
            .is_err()
        );
        if !uma {
            tr.set_fail_on_op(1);
            assert!(
                sb.upload_bytes(
                    &ctx.device,
                    &tr,
                    0,
                    &mut arena,
                    &mut ret,
                    &mut copies,
                    &[1u8; 64],
                )
                .is_err()
            );
        }
        tr.set_fail_on_op(0);
        sb.upload_bytes(
            &ctx.device,
            &tr,
            0,
            &mut arena,
            &mut ret,
            &mut copies,
            &grow,
        )
        .expect("grow upload");
        assert_eq!(copies.is_empty(), uma);
    }

    assert!(create_shared_event_with(&mut || None).is_err());
    tr.set_fail_on_op(1);
    assert!(FrameRing::new(&ctx.device, &tr).is_err());
    tr.set_fail_on_op(0);
    assert!(FrameRing::new_with(&ctx.device, &tr, &mut err_no_adapter).is_err());
    let mut ring = FrameRing::new(&ctx.device, &tr).expect("ring");
    assert_eq!(ring.allocator_count(), 3);
    assert_eq!(ring.completed_fence(), 0);
    assert!(ring.begin_frame_with(&mut || None).is_err());
    ring.set_test_faults(true, false);
    assert!(ring.begin_frame(&ctx.queue).is_err());
    ring.set_test_faults(false, true);
    let (_slot, cb) = ring.begin_frame(&ctx.queue).expect("begin");
    assert!(ring.end_and_submit(&cb, &mut noop_cb).is_err());
    ring.set_test_faults(false, false);
    let (_slot, cb2) = ring.begin_frame(&ctx.queue).expect("begin 2");
    let fv = ring
        .end_and_submit(&cb2, &mut |c| {
            noop_cb(c);
            c.commit();
        })
        .expect("submit");
    assert!(fv >= 1);
    ring.drain();
    assert!(ring.max_observed_in_flight() <= 3);
    assert!(ring.last_gpu_time_us() >= 0.0);
    assert!(begin_frame_cmd_with(&mut || Err(surface_err("fault"))).is_err());
    assert!(submit_cmd_buf_with(&mut || Err(surface_err("fault"))).is_err());

    let _ = pipeline_err("detail");
    assert!(!tier_a_source().is_empty());
    assert!(!tier_b_source().is_empty());
    assert!(!macos_build_version().is_empty());
    let digest = compute_pso_cache_digest("gpu", "x86_64", "15");
    assert_eq!(hex_digest(&digest).len(), 64);
    assert!(pso_cache_path_from_home(None, &digest).is_none());
    assert!(pso_cache_path_from_home(Some(PathBuf::from("/tmp")), &digest).is_some());
    let _ = default_pso_cache_path("gpu");

    let tmp_dir = std::env::temp_dir().join(format!("kytrix-metal-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let cache_file = tmp_dir.join("nested/pso_cache.metallib");
    fn ok_mkdir(_: &std::path::Path) -> std::io::Result<()> {
        Ok(())
    }
    fn ok_ser(_: &std::path::Path) -> Result<(), RenderError> {
        Ok(())
    }
    fn ok_rename(_: &std::path::Path, _: &std::path::Path) -> std::io::Result<()> {
        Ok(())
    }
    assert!(
        serialize_binary_archive_atomic_with(
            &cache_file,
            &mut |_| Err(std::io::Error::other("mkdir")),
            &mut ok_ser,
            &mut ok_rename,
        )
        .is_err()
    );
    assert!(
        serialize_binary_archive_atomic_with(
            &cache_file,
            &mut ok_mkdir,
            &mut |_| Err(surface_err("ser")),
            &mut ok_rename,
        )
        .is_err()
    );
    assert!(
        serialize_binary_archive_atomic_with(
            &cache_file,
            &mut ok_mkdir,
            &mut ok_ser,
            &mut |_, _| Err(std::io::Error::other("rename")),
        )
        .is_err()
    );
    assert!(
        serialize_binary_archive_atomic_with(
            std::path::Path::new(""),
            &mut ok_mkdir,
            &mut ok_ser,
            &mut ok_rename,
        )
        .is_ok()
    );

    assert!(compile_library(&ctx.device, "invalid msl syntax !!").is_err());
    let lib_a = compile_library(&ctx.device, &tier_a_source()).expect("lib_a");
    let lib_b = compile_library(&ctx.device, &tier_b_source()).expect("lib_b");
    assert!(build_pipeline_descriptor(2, &lib_a, None, None).is_err());
    assert!(compile_indices_parallel_with(&[0], &|_| Err(RenderError::NoAdapter)).is_err());
    assert!(
        !open_or_create_binary_archive_with(
            Some(&cache_file),
            &mut |_| true,
            &mut |_| None,
            &mut || None,
        )
        .1
    );

    let cold_bank =
        create_pso_bank_with_cache(&ctx.device, Some(cache_file.clone())).expect("cold");
    assert!(!cold_bank.cache_hit());
    assert!(cold_bank.try_get(P_CHART).is_ok());
    cold_bank.wait_all_ready().expect("cold ready");
    for idx in 0..PSO_COUNT {
        assert!(cold_bank.is_ready(idx));
        assert!(cold_bank.try_get(idx).is_ok());
    }
    let warm_bank = create_pso_bank_with_cache(&ctx.device, Some(cache_file)).expect("warm");
    let _ = warm_bank.cache_hit();
    warm_bank.wait_all_ready().expect("warm ready");
    assert!(
        open_or_create_binary_archive_with(None, &mut |_| false, &mut |_| None, &mut || {
            let desc = objc2_metal::MTLBinaryArchiveDescriptor::new();
            desc.setUrl(None);
            ctx.device.newBinaryArchiveWithDescriptor_error(&desc).ok()
        })
        .0
        .is_some()
    );
    let direct_arch_desc = objc2_metal::MTLBinaryArchiveDescriptor::new();
    direct_arch_desc.setUrl(None);
    let arch = ctx
        .device
        .newBinaryArchiveWithDescriptor_error(&direct_arch_desc)
        .expect("binary archive");
    let _ = serialize_binary_archive_atomic(&arch, &tmp_dir.join("empty_arch.metallib"));

    let empty_msl = compile_library(
        &ctx.device,
        "#include <metal_stdlib>\nusing namespace metal;\nkernel void k() {}",
    )
    .expect("empty msl");
    assert!(build_pipeline_descriptor(0, &empty_msl, None, None).is_err());
    let vs_only_msl = compile_library(
        &ctx.device,
        "#include <metal_stdlib>\nusing namespace metal;\nvertex float4 vs_quad() { return float4(0.0); }",
    )
    .expect("vs only msl");
    assert!(build_pipeline_descriptor(0, &vs_only_msl, None, None).is_err());
    let bad_pso_desc =
        build_pipeline_descriptor(P_CHART, &lib_a, Some(&lib_b), None).expect("chart desc");
    bad_pso_desc.setVertexDescriptor(None);
    assert!(compile_pso_from_descriptor(&ctx.device, &bad_pso_desc).is_err());
    fn fail_create_pso(
        _: &objc2_metal::MTLRenderPipelineDescriptor,
    ) -> Result<
        Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLRenderPipelineState>>,
        RenderError,
    > {
        Err(RenderError::NoAdapter)
    }
    fn ok_arch_ser(
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBinaryArchive>,
        _: &std::path::Path,
    ) -> Result<(), RenderError> {
        Ok(())
    }
    assert!(compile_tier_psos_with(&[P_CHART], &lib_a, None, None, &fail_create_pso).is_err());
    assert!(
        compile_tier_psos_with(&[P_QUAD], &lib_a, None, Some(&arch), &fail_create_pso).is_err()
    );
    assert!(
        compile_tier_psos_with(&[P_QUAD], &lib_a, None, Some(&arch), &|d| {
            compile_pso_from_descriptor(&ctx.device, d)
        })
        .is_ok()
    );
    let pop_path = tmp_dir.join("pop_arch.metallib");
    assert!(!populate_and_serialize_binary_archive_with(
        &arch,
        &pop_path,
        &empty_msl,
        &lib_b,
        &mut |_, _| true,
        &mut ok_arch_ser,
    ));
    assert!(!populate_and_serialize_binary_archive_with(
        &arch,
        &pop_path,
        &lib_a,
        &lib_b,
        &mut |_, _| false,
        &mut ok_arch_ser,
    ));
    assert!(!populate_and_serialize_binary_archive_with(
        &arch,
        &pop_path,
        &lib_a,
        &lib_b,
        &mut |_, _| true,
        &mut |_, _| err_no_adapter(),
    ));
    assert!(populate_and_serialize_binary_archive_with(
        &arch,
        &pop_path,
        &lib_a,
        &lib_b,
        &mut |_, _| true,
        &mut ok_arch_ser,
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);

    let pso_arr = create_all_pipelines_with(&lib_a, &lib_b, &mut |desc| {
        Ok(ctx
            .device
            .newRenderPipelineStateWithDescriptor_error(desc)
            .expect("pso"))
    })
    .expect("all 9 psos");
    let ready_bank = PsoBank::from_ready(pso_arr, true);
    assert!(ready_bank.cache_hit());
    assert!(ready_bank.is_ready(0));
    assert!(ready_bank.try_get(0).is_ok());
    assert!(create_all_pipelines_with(&empty_msl, &lib_b, &mut fail_create_pso).is_err());
    assert!(create_all_pipelines_with(&lib_a, &lib_b, &mut fail_create_pso).is_err());

    fn ok_tier_a_empty(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &[usize],
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>,
        _: Option<&objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBinaryArchive>>,
    ) -> Result<
        Vec<(
            usize,
            Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLRenderPipelineState>>,
        )>,
        RenderError,
    > {
        Ok(Vec::new())
    }
    fn dummy_tier_a(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &[usize],
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>,
        _: Option<&objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBinaryArchive>>,
    ) -> Result<
        Vec<(
            usize,
            Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLRenderPipelineState>>,
        )>,
        RenderError,
    > {
        Err(RenderError::NoAdapter)
    }
    fn dummy_tier_b(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        _: &[usize],
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>,
        _: &objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>,
        _: Option<&objc2::runtime::ProtocolObject<dyn objc2_metal::MTLBinaryArchive>>,
    ) -> Result<
        Vec<(
            usize,
            Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLRenderPipelineState>>,
        )>,
        RenderError,
    > {
        Err(RenderError::NoAdapter)
    }
    fn fail_compile_lib(
        _: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
    ) -> Result<Retained<objc2::runtime::ProtocolObject<dyn objc2_metal::MTLLibrary>>, RenderError>
    {
        Err(RenderError::NoAdapter)
    }
    assert!(
        create_pso_bank_with_ops(
            &ctx.device,
            None,
            &mut |_| err_no_adapter(),
            &mut dummy_tier_a,
            Box::new(fail_compile_lib),
            Box::new(dummy_tier_b),
        )
        .is_err()
    );
    assert!(
        create_pso_bank_with_ops(
            &ctx.device,
            None,
            &mut |d| compile_library(d, &tier_a_source()),
            &mut dummy_tier_a,
            Box::new(fail_compile_lib),
            Box::new(dummy_tier_b),
        )
        .is_err()
    );
    let err_bg_bank = create_pso_bank_with_ops(
        &ctx.device,
        None,
        &mut |d| compile_library(d, &tier_a_source()),
        &mut ok_tier_a_empty,
        Box::new(fail_compile_lib),
        Box::new(dummy_tier_b),
    )
    .expect("bg err spawn");
    assert!(err_bg_bank.try_get(0).is_err());
    let err_tier_b_bank = create_pso_bank_with_ops(
        &ctx.device,
        None,
        &mut |d| compile_library(d, &tier_a_source()),
        &mut ok_tier_a_empty,
        Box::new(|d| compile_library(d, &tier_b_source())),
        Box::new(dummy_tier_b),
    )
    .expect("bg tier b err spawn");
    assert!(err_tier_b_bank.try_get(2).is_err());

    let empty_slots: Arc<[PsoSlotCell; PSO_COUNT]> =
        Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    let empty_join = std::thread::spawn(|| Ok(()));
    let empty_bank = PsoBank::from_split(empty_slots, empty_join, false);
    assert!(!empty_bank.is_ready(0));
    assert!(empty_bank.try_get(0).is_err());

    let slot_dl = DisplayLinkDrawableSlot::new();
    assert!(!slot_dl.is_attached());
    assert!(!slot_dl.has_pending());
    assert!(slot_dl.target_presentation_s().is_none());
    assert!(slot_dl.take().is_none());
    slot_dl.clear();

    let layer = CAMetalLayer::new();
    layer.setDevice(Some(&ctx.device));
    layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm_sRGB);
    layer.setDrawableSize(CGSize::new(128.0, 128.0));
    layer.setMaximumDrawableCount(2);
    assert!(
        MetalPresenter::new_with(Retained::clone(&layer), (128, 128), None, &mut |_| {
            err_no_adapter()
        })
        .is_err()
    );
    assert!(
        MetalPresenter::new_with_colorspace(
            &ctx,
            Retained::clone(&layer),
            128,
            128,
            1.0,
            None,
            &mut || None,
        )
        .is_err()
    );
    let mut pres_no_dl = MetalPresenter::new(&ctx, Retained::clone(&layer), 128, 128, 2.0, None)
        .expect("pres no dl");
    assert!(pres_no_dl.acquire_with(&mut |_| None).is_none());
    let mut pres = MetalPresenter::new(
        &ctx,
        Retained::clone(&layer),
        128,
        128,
        2.0,
        Some(Arc::clone(&slot_dl)),
    )
    .expect("presenter");
    assert_eq!(pres.active_dimensions(), (128, 128));
    assert!(!pres.will_reconfigure_on_resize(128, 128));
    assert!(pres.will_reconfigure_on_resize(256, 128));
    pres.set_in_modal_loop(true);
    assert_eq!(pres.current_max_latency(), 2);
    pres.set_in_modal_loop(false);
    assert_eq!(pres.current_max_latency(), 1);
    pres.set_needs_backdrop_read(true);
    pres.set_needs_backdrop_read(false);
    fn noop_present() {}
    fn noop_sched(_: &objc2::runtime::ProtocolObject<dyn objc2_quartz_core::CAMetalDrawable>) {}
    fn noop_pres_now(_: &objc2::runtime::ProtocolObject<dyn objc2_quartz_core::CAMetalDrawable>) {}
    let drawable = layer.nextDrawable().expect("drawable 1");
    slot_dl.store(drawable, 12.34);
    assert!(slot_dl.target_presentation_s().is_some());
    assert!(pres.acquire_with(&mut |_| None).is_some());
    let cb_p = ctx.queue.commandBuffer().expect("cb");
    pres.commit_and_present(&cb_p);
    cb_p.waitUntilCompleted();
    let drawable2 = layer.nextDrawable().expect("drawable 2");
    pres.set_in_modal_loop(true);
    slot_dl.store(drawable2, 0.0);
    assert!(pres.acquire_with(&mut |_| None).is_some());
    let cb_p2 = ctx.queue.commandBuffer().expect("cb2");
    pres.commit_and_present(&cb_p2);
    cb_p2.waitUntilCompleted();
    pres.set_in_modal_loop(false);
    let drawable3 = layer.nextDrawable().expect("drawable 3");
    pres.set_needs_backdrop_read(true);
    slot_dl.store(drawable3, 0.0);
    let _ = pres.acquire_with(&mut |_| None);
    pres.set_needs_backdrop_read(false);
    let drawable4 = layer.nextDrawable().expect("drawable 4");
    assert!(pres.acquire_with(&mut |_| None).is_none());
    let mut commits_m = 0usize;
    let mut sched_m = 0usize;
    let mut pres_now = 0usize;
    commit_and_present_with(
        true,
        Some(QueuedMetalDrawable {
            drawable: drawable4,
            target_presentation_s: 0.0,
        }),
        &mut || commits_m += 1,
        &mut || {
            noop_present();
            sched_m += 1;
        },
        &mut noop_sched,
        &mut |d| {
            noop_pres_now(d);
            pres_now += 1;
        },
    );
    assert_eq!((commits_m, sched_m, pres_now), (1, 1, 1));
    let d_stale = layer.nextDrawable().expect("stale drawable");
    assert!(!pres.resize(128, 128));
    assert!(pres.resize(256, 160));
    assert_eq!(pres.resize_buffers_count(), 1);
    slot_dl.store(d_stale, 0.0);
    assert!(pres.acquire_with(&mut |_| None).is_none());
    assert!(pres.acquire_with(&mut |_| None).is_none());
    let next_called = std::cell::Cell::new(0usize);
    let mut count_next = |_: &CAMetalLayer| -> Option<
        Retained<objc2::runtime::ProtocolObject<dyn objc2_quartz_core::CAMetalDrawable>>,
    > {
        next_called.set(next_called.get() + 1);
        None
    };
    assert!(pres.acquire_with(&mut count_next).is_none());
    assert_eq!(next_called.get(), 1);
    slot_dl.set_attached(true);
    assert!(slot_dl.is_attached());
    assert!(pres.acquire_with(&mut count_next).is_none());
    assert_eq!(next_called.get(), 1);
    let d_wrong_usage = layer.nextDrawable().expect("wrong usage drawable");
    pres.set_needs_backdrop_read(true);
    slot_dl.store(d_wrong_usage, 1.0);
    assert!(pres.acquire_with(&mut count_next).is_none());
    assert_eq!(next_called.get(), 1);
    pres.set_needs_backdrop_read(false);
    slot_dl.set_attached(false);
    assert!(!slot_dl.is_attached());
    let mut dummy_commits = 0usize;
    commit_and_present_with(
        false,
        None,
        &mut || dummy_commits += 1,
        &mut noop_present,
        &mut noop_sched,
        &mut noop_pres_now,
    );
    assert_eq!(dummy_commits, 1);
    let d_sched = layer.nextDrawable().expect("sched drawable");
    let mut sched_commits = 0usize;
    commit_and_present_with(
        false,
        Some(QueuedMetalDrawable {
            drawable: d_sched,
            target_presentation_s: 1.0,
        }),
        &mut || sched_commits += 1,
        &mut noop_present,
        &mut noop_sched,
        &mut noop_pres_now,
    );
    assert_eq!(sched_commits, 1);

    assert!(
        MetalRenderer::build_with_ops(
            err_no_adapter(),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut dummy_pres_init,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut |_, _| err_no_adapter(),
            &mut make_tex_ctx,
            &mut dummy_pres_init,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut |_, _| err_no_adapter(),
            &mut dummy_pres_init,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut dummy_pres_init,
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut |_, tr| {
                tr.set_fail_on_op(1);
                Ok((None, Some((64, 64, 64, 64))))
            },
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut |_, tr| {
                tr.set_fail_on_op(9);
                Ok((None, Some((64, 64, 64, 64))))
            },
        )
        .is_err()
    );
    assert!(
        MetalRenderer::build_with_ops(
            Ok(Arc::clone(&ctx)),
            &mut make_ring_ctx,
            &mut make_tex_ctx,
            &mut |_, tr| {
                tr.set_fail_on_op(25);
                Ok((None, Some((64, 64, 64, 64))))
            },
        )
        .is_err()
    );
    assert!(
        MetalRenderer::new_with_presenter(BackendMode::Auto, &mut |_| err_no_adapter()).is_err()
    );
    let mut pres_r = MetalRenderer::new_with_presenter(BackendMode::Auto, &mut |c| {
        MetalPresenter::new(c, Retained::clone(&layer), 64, 64, 1.0, None)
    })
    .expect("pres renderer");
    assert_eq!(pres_r.surface_capacity_dimensions(), Some((64, 64)));
    assert!(pres_r.readback().is_err());
    assert!(pres_r.readback_full_target().is_err());
    pres_r.set_in_modal_loop(true);
    assert_eq!(pres_r.current_max_latency(), 2);
    pres_r.set_in_modal_loop(false);
    pres_r.resize(96, 96).expect("pres resize");
    pres_r.resize(96, 96).expect("pres resize same");
    assert_eq!(pres_r.resize_buffers_count(), 1);
    let _ = pres_r.has_unified_memory();
    let _ = pres_r.context();
    let _ = pres_r.tracker_ref();
    let _ = pres_r.ring_mut();

    let mut no_target_r =
        MetalRenderer::build_with_context(Ok(Arc::clone(&ctx)), &mut |_, _| Ok((None, None)))
            .expect("no target");
    assert!(no_target_r.readback().is_err());
    assert!(no_target_r.readback_full_target().is_err());
    assert!(
        no_target_r
            .render_frame(
                &DisplayList::default(),
                &MotionTable::default(),
                &mut GlyphAtlas::new(64, 4)
            )
            .is_err()
    );

    let mut cap_r = MetalRenderer::new_headless_with_capacity(
        128,
        128,
        128 + AUX_TARGET_QUANTUM * 2,
        128 + AUX_TARGET_QUANTUM * 2,
        BackendMode::Auto,
    )
    .expect("cap renderer");
    let mut dl = DisplayList::default();
    dl.reset([128, 128], Theme::dark().palette.canvas);
    dl.generation = 1;
    dl.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    dl.clips.push(GpuClipEntry {
        rect: [0.0, 0.0, 128.0, 128.0],
        radii: [4.0; 4],
        parent: 0,
        motion_id: 0,
        pad: [0; 2],
    });
    dl.emit_quad(EffectQuad {
        rect: [8.0, 8.0, 32.0, 32.0],
        radii: [4.0; 4],
        fills: [Color::hex(0xEF4444).to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 1, 0, 0, 0, 0],
    });
    dl.emit_brand_loader(GpuBrandLoader {
        rect: [48.0, 8.0, 24.0, 24.0],
        opacity: 1.0,
        clip_id: 0,
        motion_id: 0,
        variant: 0,
    });
    let mut tess = TessellatedChart::default();
    tess.vertices.extend_from_slice(&[
        GpuChartVertex {
            pos: [10.0, 50.0],
            color: Color::hex(0x38BDF8).to_premul_linear(),
            aa_coord: 0.0,
            aa_feather: 0.25,
        },
        GpuChartVertex {
            pos: [40.0, 50.0],
            color: Color::hex(0x38BDF8).to_premul_linear(),
            aa_coord: 0.0,
            aa_feather: 0.25,
        },
        GpuChartVertex {
            pos: [25.0, 80.0],
            color: Color::hex(0x38BDF8).to_premul_linear(),
            aa_coord: 0.0,
            aa_feather: 0.25,
        },
    ]);
    tess.indices.extend_from_slice(&[0, 1, 2]);
    dl.emit_chart(ChartDrawItem {
        tess: Arc::new(tess),
        clip_id: 1,
        motion_id: 0,
    });
    for kind in 0..4u32 {
        dl.emit_chart_glow(GpuChartGlow {
            bounds: [
                50.0 + kind as f32 * 16.0,
                50.0,
                66.0 + kind as f32 * 16.0,
                74.0,
            ],
            color: Color::hex(0x22C55E).to_premul_linear(),
            geom_a: [
                54.0 + kind as f32 * 16.0,
                54.0,
                62.0 + kind as f32 * 16.0,
                70.0,
            ],
            geom_b: [58.0 + kind as f32 * 16.0, 52.0, 72.0, 1.5],
            geom_c: [1.0, 1.0, 0.0, 0.0],
            falloff: [2.0, 6.0, 0.45, 0.25],
            kind,
            clip_id: 1,
            motion_id: 0,
            max_r: 8.0,
        });
    }
    let semi_img = Arc::new(DecodedImage::from_srgb_rgba8(
        2,
        2,
        vec![
            255, 0, 0, 128, 0, 255, 0, 255, 0, 0, 255, 0, 255, 255, 255, 180,
        ],
    ));
    dl.images.push((ResourceId(70_001), semi_img));
    dl.emit_tex_quad(
        TexQuad {
            rect: [8.0, 90.0, 16.0, 16.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [4.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(0),
    );
    dl.push_layer([0.0, 0.0, 128.0, 128.0], 0.75, 0);
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [30.0, 90.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl.pop_layer();
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [60.0, 90.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl.emit_backdrop_blur(BackdropBlurItem {
        rect: [92.0, 90.0, 24.0, 24.0],
        radii: [4.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });

    let mut atlas = GlyphAtlas::new(64, 4);
    let mut motion = MotionTable::default();
    let mut app_m = App::new();
    let wid_m = app_m.create_window(
        "metal-motion",
        LogicalSize::new(px(128.0), px(128.0)),
        ScaleFactor::ONE,
    );
    let root_m = app_m.window(wid_m).unwrap().root();
    let n_m = app_m
        .window_mut(wid_m)
        .unwrap()
        .create_box(root_m, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    let (slot_m, _, _) = motion.bind_node_full(
        n_m,
        0,
        Vec2::new(2.0, 3.0),
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0, 0.0, 10.0, 10.0],
        Affine2D::translate(2.0, 3.0),
        false,
    );
    let bd_static = BackdropBlurItem {
        rect: [10.0, 10.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 6.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    };
    let bd_moved = BackdropBlurItem {
        motion_id: slot_m,
        ..bd_static
    };
    let _ = backdrop_world_rect(&bd_static, &motion);
    let _ = backdrop_world_rect(&bd_moved, &motion);
    let _ = expand_rect_over_backdrops([10, 10, 10, 10], &[bd_moved], &motion, (128, 128));
    let _ = expand_rect_over_backdrops([0, 0, 120, 120], &[bd_static], &motion, (128, 128));

    let st1 = cap_r
        .render_first_frame(&dl, &motion, &mut atlas)
        .expect("first");
    assert!(!st1.skipped);
    assert!(cap_r.aux_alloc_generation() >= 2);
    assert!(cap_r.backdrop_copy_count() >= 1);
    assert!(cap_r.kawase_pass_count() >= 2);
    assert!(cap_r.backdrop_capacity().is_some());
    assert!(cap_r.image_atlas_page_count() >= 1);
    assert!(cap_r.image_cache_len() >= 1);
    assert!(cap_r.has_cached_image(ResourceId(70_001)));

    let st_mot = cap_r
        .render_motion_only(&dl, &motion, &mut atlas)
        .expect("motion only");
    assert_eq!(st_mot.atlas_upload_bytes, 0);
    assert_eq!(cap_r.batch_rebuilds(), 1);

    let full_img = cap_r.readback_full_target().expect("full target readback");
    assert!(full_img.width > 128);
    let active_img = cap_r.readback().expect("active readback");
    assert_eq!((active_img.width, active_img.height), (128, 128));

    let off_tex = create_private_texture2d(
        &cap_r.context().device,
        cap_r.tracker_ref(),
        8,
        8,
        MTLPixelFormat::BGRA8Unorm_sRGB,
        MTLTextureUsage::RenderTarget,
    )
    .expect("rb tex");
    fn make_rb_shared(
        d: &objc2::runtime::ProtocolObject<dyn MTLDevice>,
        t: &Arc<GpuMemoryTracker>,
        sz: u64,
    ) -> Result<crate::render::metal::memory::TrackedBuffer, RenderError> {
        create_buffer(d, t, sz, MTLResourceOptions::StorageModeShared)
    }
    fn rb_begin_ok(
        r: &mut FrameRing,
        q: &objc2::runtime::ProtocolObject<dyn MTLCommandQueue>,
    ) -> Result<
        (
            usize,
            Retained<objc2::runtime::ProtocolObject<dyn MTLCommandBuffer>>,
        ),
        RenderError,
    > {
        r.begin_frame(q)
    }
    fn rb_submit_ok(
        r: &mut FrameRing,
        cb: &objc2::runtime::ProtocolObject<dyn MTLCommandBuffer>,
    ) -> Result<u64, RenderError> {
        r.end_and_submit(cb, &mut |c| c.commit())
    }
    fn rb_map_ok(
        b: &objc2::runtime::ProtocolObject<dyn MTLBuffer>,
    ) -> Result<*mut u8, RenderError> {
        Ok(b.contents().as_ptr().cast::<u8>())
    }
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut make_rb_shared,
                &mut rb_begin_ok,
                &mut rb_submit_ok,
                &mut rb_map_ok,
            )
            .is_ok()
    );
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut |_, _, _| Err(RenderError::Readback("rb alloc".into())),
                &mut rb_begin_ok,
                &mut rb_submit_ok,
                &mut rb_map_ok,
            )
            .is_err()
    );
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut make_rb_shared,
                &mut |_, _| Err(RenderError::Readback("begin".into())),
                &mut rb_submit_ok,
                &mut rb_map_ok,
            )
            .is_err()
    );
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut make_rb_shared,
                &mut rb_begin_ok,
                &mut |_, _| Err(RenderError::Readback("submit".into())),
                &mut rb_map_ok,
            )
            .is_err()
    );
    assert!(
        cap_r
            .readback_texture_region_with(
                &off_tex.texture,
                8,
                8,
                &mut make_rb_shared,
                &mut rb_begin_ok,
                &mut rb_submit_ok,
                &mut |_| Err(RenderError::Readback("map".into())),
            )
            .is_err()
    );

    assert!(RendererBackend::backend_name(&cap_r).starts_with("Metal("));
    RendererBackend::set_in_modal_loop(&mut cap_r, true);
    cap_r.touch_cached_image((ResourceId(999_999), 1, 1));

    let mut dl_semi = DisplayList::default();
    dl_semi.reset([128, 128], Color::rgba8(0, 0, 0, 0));
    dl_semi.generation = 2;
    dl_semi.emit_quad(EffectQuad {
        rect: [4.0, 4.0, 32.0, 32.0],
        radii: [0.0; 4],
        fills: [Color::rgba8(200, 100, 50, 128).to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    dl_semi.images.push((
        ResourceId(70_010),
        Arc::new(DecodedImage {
            width: 0,
            height: 0,
            pixels: Bytes::new(),
        }),
    ));
    dl_semi.images.push((
        ResourceId(70_011),
        Arc::new(DecodedImage {
            width: 4,
            height: 4,
            pixels: Bytes::from_static(&[1, 2, 3]),
        }),
    ));
    dl_semi.images.push((
        ResourceId(70_012),
        Arc::new(DecodedImage::from_srgb_rgba8(2, 2, vec![255; 16])),
    ));
    dl_semi.images.push((
        ResourceId(70_013),
        Arc::new(DecodedImage::from_srgb_rgba8(2, 2, vec![200; 16])),
    ));
    let empty_tess = TessellatedChart::default();
    let empty_chart_idx = dl_semi.charts.len() as u32;
    dl_semi.charts.push(ChartDrawItem {
        tess: Arc::new(empty_tess),
        clip_id: 0,
        motion_id: 0,
    });
    dl_semi
        .items
        .push(crate::scene::RenderBatch::Chart(empty_chart_idx));
    dl_semi.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 4.0, 4.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(0),
    );
    dl_semi.emit_tex_quad(
        TexQuad {
            rect: [2.0, 2.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(2),
    );
    dl_semi.emit_tex_quad(
        TexQuad {
            rect: [12.0, 2.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(3),
    );
    dl_semi.push_layer([0.0, 0.0, 128.0, 128.0], 0.0, 0);
    dl_semi.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
    dl_semi.emit_quad(EffectQuad::default());
    dl_semi.pop_layer();
    dl_semi.pop_layer();
    dl_semi.pop_layer();
    dl_semi.push_layer([0.0, 0.0, 128.0, 128.0], 0.75, 0);
    dl_semi.push_layer([0.0, 0.0, 128.0, 128.0], 0.5, 0);
    dl_semi.pop_layer();
    dl_semi.push_layer([0.0, 0.0, 128.0, 128.0], 0.6, 0);
    let _ = cap_r
        .render_frame(&dl_semi, &motion, &mut atlas)
        .expect("semi + unclosed layers");
    let _ = cap_r
        .render_motion_only(&dl_semi, &motion, &mut atlas)
        .expect("motion only with null image key");
    let semi_rb = cap_r.readback().expect("semi readback");
    assert_eq!((semi_rb.width, semi_rb.height), (128, 128));

    let mut dl_empty = DisplayList::default();
    dl_empty.reset([128, 128], Color::hex(0x111111));
    dl_empty.clips.clear();
    dl_empty.generation = 3;
    let _ = cap_r
        .render_frame(&dl_empty, &motion, &mut atlas)
        .expect("empty dl");

    let mut dl_bd_reuse = DisplayList::default();
    dl_bd_reuse.reset([128, 128], Color::hex(0x16161A));
    dl_bd_reuse.generation = 4;
    dl_bd_reuse.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_bd_reuse.emit_backdrop_blur(BackdropBlurItem {
        rect: [80.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_bd_reuse.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 80.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_bd_reuse.emit_backdrop_blur(bd_moved);
    let _ = cap_r
        .render_frame(&dl_bd_reuse, &motion, &mut atlas)
        .expect("bd reuse + diff blur + motion");

    cap_r.set_frame_damage(RenderDamage::Partial([80, 80, 20, 20]));
    let _ = cap_r
        .render_frame(&dl_bd_reuse, &motion, &mut atlas)
        .expect("partial bd skip");

    let mut big_r = MetalRenderer::new_headless(1024, 1024, BackendMode::Auto).expect("big r");
    let mut dl_big = DisplayList::default();
    dl_big.reset([1024, 1024], Color::hex(0x16161A));
    dl_big.generation = 1;
    dl_big.push_layer([0.0, 0.0, 1024.0, 1024.0], 0.8, 0);
    dl_big.emit_quad(EffectQuad {
        rect: [10.0, 10.0, 40.0, 40.0],
        radii: [0.0; 4],
        fills: [Color::WHITE.to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    dl_big.pop_layer();
    let _ = big_r
        .render_frame(&dl_big, &motion, &mut atlas)
        .expect("big layer");
    let mut dl_small = DisplayList::default();
    dl_small.reset([64, 64], Color::hex(0x16161A));
    dl_small.generation = 2;
    let _ = big_r
        .render_frame(&dl_small, &motion, &mut atlas)
        .expect("shrink offscreen");
    big_r
        .trim_idle_resources()
        .expect("trim layers + offscreen");
    cap_r.trim_idle_resources().expect("trim");

    let mut evict_r = MetalRenderer::new_headless(128, 128, BackendMode::Auto).expect("evict r");
    let mut dl_evict = DisplayList::default();
    dl_evict.reset([128, 128], Theme::dark().palette.canvas);
    dl_evict.generation = 1;
    let big_px = Arc::new(DecodedImage::from_srgb_rgba8(
        160,
        160,
        [0u8, 255, 0, 255].repeat(160 * 160),
    ));
    dl_evict.images.push((ResourceId(1), Arc::clone(&big_px)));
    let tile_px = Arc::new(DecodedImage::from_srgb_rgba8(
        120,
        120,
        [0u8, 128, 255, 255].repeat(120 * 120),
    ));
    for i in 0..18u32 {
        dl_evict
            .images
            .push((ResourceId(10_000 + i), Arc::clone(&tile_px)));
    }
    let px1 = Arc::new(DecodedImage::from_srgb_rgba8(1, 1, vec![255, 0, 0, 255]));
    for i in 0..515u32 {
        dl_evict
            .images
            .push((ResourceId(80_000 + i), Arc::clone(&px1)));
    }
    let _ = evict_r
        .render_frame(&dl_evict, &motion, &mut atlas)
        .expect("evict batch 1");
    dl_evict.generation = 2;
    dl_evict.images.clear();
    dl_evict.images.push((ResourceId(90_001), Arc::clone(&px1)));
    dl_evict.images.push((ResourceId(80_514), Arc::clone(&px1)));
    dl_evict.emit_tex_quad(
        TexQuad {
            rect: [4.0, 4.0, 8.0, 8.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: Color::WHITE.to_premul_linear(),
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Image(1),
    );
    let _ = evict_r
        .render_frame(&dl_evict, &motion, &mut atlas)
        .expect("evict batch 2");
    assert!(evict_r.image_cache_len() <= 512);
    assert!(evict_r.image_atlas_page_count() >= 2);
    let _ = evict_r
        .render_frame(&dl_empty, &motion, &mut atlas)
        .expect("recycle retired image allocs");

    let mut atlas_sw = GlyphAtlas::new(256, 2);
    let mask_px = vec![255u8; 4 * 4 * 4];
    let fill_px = vec![255u8; 200 * 200 * 4];
    let _ = atlas_sw.alloc_upload(
        crate::text::atlas::AtlasKind::Mask,
        200,
        200,
        0,
        0,
        &fill_px,
    );
    let _ = atlas_sw.alloc_upload(
        crate::text::atlas::AtlasKind::Mask,
        200,
        200,
        0,
        0,
        &fill_px,
    );
    let mut atlas_r = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("atlas r");
    let _ = atlas_r
        .render_frame(&dl_empty, &motion, &mut atlas_sw)
        .expect("atlas mask pages");
    let _ = atlas_sw.alloc_upload(crate::text::atlas::AtlasKind::Mask, 4, 4, 0, 0, &mask_px);
    let _ = atlas_r
        .render_frame(&dl_empty, &motion, &mut atlas_sw)
        .expect("atlas inc dirty");
    let _ = atlas_sw.alloc_upload(crate::text::atlas::AtlasKind::Mask, 4, 4, 0, 0, &mask_px);
    let _ = atlas_sw.drain_dirty_uploads();
    let _ = atlas_r
        .render_frame(&dl_empty, &motion, &mut atlas_sw)
        .expect("atlas non-inc rev");
    let _ = atlas_sw.alloc_upload(
        crate::text::atlas::AtlasKind::Color,
        200,
        200,
        0,
        0,
        &fill_px,
    );
    let _ = atlas_r
        .render_frame(&dl_empty, &motion, &mut atlas_sw)
        .expect("atlas kind replace");

    let mut empty_dmg = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("dmg r");
    let mut dl_dmg = DisplayList::default();
    dl_dmg.reset([64, 64], Color::rgba8(22, 22, 26, 128));
    dl_dmg.emit_quad(EffectQuad {
        rect: [8.0, 8.0, 16.0, 16.0],
        radii: [0.0; 4],
        fills: [Color::WHITE.to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    let _ = empty_dmg
        .render_frame(&dl_dmg, &motion, &mut atlas)
        .expect("initial");
    empty_dmg.set_frame_damage(RenderDamage::Empty);
    let skipped = empty_dmg
        .render_frame(&dl_dmg, &motion, &mut atlas)
        .expect("empty dmg");
    assert_eq!(skipped.draw_calls, 0);
    empty_dmg.set_frame_damage(RenderDamage::Partial([9999, 9999, 10, 10]));
    let oob = empty_dmg
        .render_frame(&dl_dmg, &motion, &mut atlas)
        .expect("oob partial");
    assert_eq!(oob.draw_calls, 0);
    empty_dmg.set_frame_damage(RenderDamage::Partial([8, 8, 16, 16]));
    let partial = empty_dmg
        .render_frame(&dl_dmg, &motion, &mut atlas)
        .expect("partial translucent");
    assert!(partial.draw_calls >= 1);
    let mut dl_zero_clear = DisplayList::default();
    dl_zero_clear.reset([64, 64], Color::rgba8(0, 0, 0, 0));
    dl_zero_clear.emit_quad(EffectQuad::default());
    empty_dmg.set_frame_damage(RenderDamage::Partial([0, 0, 16, 16]));
    let _ = empty_dmg
        .render_frame(&dl_zero_clear, &motion, &mut atlas)
        .expect("partial transparent zero clear");

    let mut dl_small_layer = DisplayList::default();
    dl_small_layer.reset([64, 64], Color::hex(0x16161A));
    dl_small_layer.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_small_layer.pop_layer();
    let mut grow_layer_r = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("grow lr");
    let _ = grow_layer_r
        .render_frame(&dl_small_layer, &motion, &mut atlas)
        .expect("small layer frame");
    let _ = grow_layer_r
        .render_frame(&dl_big, &motion, &mut atlas)
        .expect("grow layer frame");

    let discrete_ctx = Arc::new(SharedMetalContext {
        device: Retained::clone(&ctx.device),
        queue: Retained::clone(&ctx.queue),
        sampler: Retained::clone(&ctx.sampler),
        psos: create_pso_bank_with_cache(&ctx.device, None).expect("discrete psos"),
        backend_label: "Metal(Discrete)",
        has_unified_memory: false,
    });
    let mut discrete_r = MetalRenderer::build_with_context(Ok(discrete_ctx), &mut |_, _| {
        Ok((None, Some((128, 128, 128, 128))))
    })
    .expect("discrete r");
    let _ = discrete_r
        .render_frame(&dl, &motion, &mut atlas)
        .expect("discrete frame");

    for fail_op in 1..=32u64 {
        let mut fr = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("fault r");
        let mut atlas_f = GlyphAtlas::new(256, 2);
        let _ = atlas_f.alloc_upload(crate::text::atlas::AtlasKind::Mask, 4, 4, 0, 0, &mask_px);
        let mut dl_f = DisplayList::default();
        dl_f.reset([256, 256], Color::rgba8(20, 30, 40, 128));
        dl_f.generation = 99;
        dl_f.ambient_backdrop = dl.ambient_backdrop;
        for _ in 0..270 {
            dl_f.clips.push(GpuClipEntry {
                rect: [0.0, 0.0, 256.0, 256.0],
                radii: [0.0; 4],
                parent: 0,
                motion_id: 0,
                pad: [0; 2],
            });
        }
        for _ in 0..270 {
            dl_f.emit_quad(EffectQuad::default());
        }
        for _ in 0..1030 {
            dl_f.emit_tex_quad(
                TexQuad {
                    rect: [0.0, 0.0, 4.0, 4.0],
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color: Color::WHITE.to_premul_linear(),
                    radii: [0.0; 4],
                    meta: [0, 0, TexQuad::MODE_IMAGE, 0],
                },
                TexSource::Image(0),
            );
        }
        for _ in 0..20 {
            dl_f.emit_brand_loader(GpuBrandLoader {
                rect: [0.0, 0.0, 16.0, 16.0],
                opacity: 1.0,
                clip_id: 0,
                motion_id: 0,
                variant: 0,
            });
        }
        for _ in 0..20 {
            let mut t = TessellatedChart::default();
            t.vertices.resize(
                16,
                GpuChartVertex {
                    pos: [1.0, 1.0],
                    color: [1.0; 4],
                    aa_coord: 0.0,
                    aa_feather: 0.25,
                },
            );
            t.indices.resize(30, 0);
            dl_f.emit_chart(ChartDrawItem {
                tess: Arc::new(t),
                clip_id: 0,
                motion_id: 0,
            });
        }
        for _ in 0..20 {
            dl_f.emit_chart_glow(GpuChartGlow::default());
        }
        dl_f.images
            .push((ResourceId(70_001), Arc::clone(&dl.images[0].1)));
        dl_f.images.push((ResourceId(70_002), Arc::clone(&big_px)));
        dl_f.push_layer([0.0, 0.0, 256.0, 256.0], 0.8, 0);
        dl_f.emit_backdrop_blur(BackdropBlurItem {
            rect: [8.0, 8.0, 24.0, 24.0],
            radii: [0.0; 4],
            blur_px: 8.0,
            clip_id: 0,
            motion_id: 0,
            pad: 0,
        });
        dl_f.pop_layer();
        fr.set_frame_damage(RenderDamage::Partial([0, 0, 64, 64]));
        fr.tracker_ref().set_fail_on_op(fail_op);
        let res = fr.render_frame(&dl_f, &motion, &mut atlas_f);
        fr.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    for fail_op in 1..=14u64 {
        let mut fr_b = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("fault rb");
        let mut atlas_b = GlyphAtlas::new(256, 2);
        let _ = atlas_b.alloc_upload(crate::text::atlas::AtlasKind::Mask, 4, 4, 0, 0, &mask_px);
        let mut dl_init = DisplayList::default();
        dl_init.reset([64, 64], Color::hex(0x111111));
        dl_init.generation = 1;
        let _ = fr_b
            .render_frame(&dl_init, &motion, &mut atlas_b)
            .expect("init rb");
        let _ = atlas_b.alloc_upload(crate::text::atlas::AtlasKind::Mask, 4, 4, 0, 0, &mask_px);
        let mut dl_b = DisplayList::default();
        dl_b.reset([64, 64], Color::rgba8(20, 30, 40, 128));
        dl_b.generation = 2;
        dl_b.emit_quad(EffectQuad::default());
        fr_b.set_frame_damage(RenderDamage::Partial([0, 0, 32, 32]));
        fr_b.tracker_ref().set_fail_on_op(fail_op);
        let res = fr_b.render_frame(&dl_b, &motion, &mut atlas_b);
        fr_b.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut ring_fault_r = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("ring f");
    ring_fault_r.ring_mut().set_test_faults(true, false);
    assert!(
        ring_fault_r
            .render_frame(&dl_small, &motion, &mut atlas)
            .is_err()
    );
    assert!(
        ring_fault_r
            .render_first_frame(&dl_small, &motion, &mut atlas)
            .is_err()
    );
    ring_fault_r.ring_mut().set_test_faults(false, true);
    assert!(
        ring_fault_r
            .render_frame(&dl_small, &motion, &mut atlas)
            .is_err()
    );
    ring_fault_r.ring_mut().set_test_faults(false, false);

    ring_fault_r.set_fail_encoder_on_op(1);
    assert!(ring_fault_r.readback().is_err());
    ring_fault_r.set_fail_encoder_on_op(0);

    let mut enc_fresh = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("enc fresh");
    enc_fresh.set_fail_encoder_on_op(1);
    assert!(
        enc_fresh
            .render_frame(&dl_small, &motion, &mut atlas)
            .is_err()
    );
    enc_fresh.set_fail_encoder_on_op(0);
    let _ = enc_fresh
        .render_frame(&dl_small, &motion, &mut atlas)
        .expect("enc warm");
    enc_fresh.set_fail_encoder_on_op(1);
    assert!(
        enc_fresh
            .render_frame(&dl_small, &motion, &mut atlas)
            .is_err()
    );
    enc_fresh.set_fail_encoder_on_op(0);

    let mut dl_enc_q = DisplayList::default();
    dl_enc_q.reset([64, 64], Color::hex(0x16161A));
    dl_enc_q.generation = 10;
    dl_enc_q.emit_quad(EffectQuad::default());
    enc_fresh.set_fail_encoder_on_op(1);
    assert!(
        enc_fresh
            .render_frame(&dl_enc_q, &motion, &mut atlas)
            .is_err()
    );
    enc_fresh.set_fail_encoder_on_op(0);

    let mut dl_enc_nested = DisplayList::default();
    dl_enc_nested.reset([64, 64], Color::hex(0x16161A));
    dl_enc_nested.generation = 11;
    dl_enc_nested.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_enc_nested.push_layer([0.0, 0.0, 64.0, 64.0], 0.7, 0);
    dl_enc_nested.emit_quad(EffectQuad::default());
    dl_enc_nested.pop_layer();
    dl_enc_nested.pop_layer();
    dl_enc_nested.push_layer([0.0, 0.0, 64.0, 64.0], 0.5, 0);
    dl_enc_nested.pop_layer();
    dl_enc_nested.push_layer([0.0, 0.0, 64.0, 64.0], 0.6, 0);
    for op in 1..=8u64 {
        enc_fresh.set_fail_encoder_on_op(op);
        let res = enc_fresh.render_frame(&dl_enc_nested, &motion, &mut atlas);
        enc_fresh.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_enc_bd = DisplayList::default();
    dl_enc_bd.reset([64, 64], Color::hex(0x16161A));
    dl_enc_bd.generation = 12;
    dl_enc_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    dl_enc_bd.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_enc_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [8.0, 8.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    for op in 1..=14u64 {
        enc_fresh.set_fail_encoder_on_op(op);
        let res = enc_fresh.render_frame(&dl_enc_bd, &motion, &mut atlas);
        enc_fresh.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut trim_err_r = MetalRenderer::new_headless_with_capacity(
        64,
        64,
        64 + AUX_TARGET_QUANTUM * 2,
        64 + AUX_TARGET_QUANTUM * 2,
        BackendMode::Auto,
    )
    .expect("trim err r");
    trim_err_r.tracker_ref().set_fail_on_op(1);
    assert!(trim_err_r.trim_idle_resources().is_err());
    trim_err_r.tracker_ref().set_fail_on_op(0);

    let err_ctx = Arc::new(SharedMetalContext {
        device: Retained::clone(&ctx.device),
        queue: Retained::clone(&ctx.queue),
        sampler: Retained::clone(&ctx.sampler),
        psos: err_tier_b_bank,
        backend_label: "Metal(Err)",
        has_unified_memory: ctx.has_unified_memory,
    });
    let mut err_pso_r = MetalRenderer::build_with_context(Ok(err_ctx), &mut |_, _| {
        Ok((None, Some((64, 64, 64, 64))))
    })
    .expect("err pso r");
    assert!(err_pso_r.render_frame(&dl, &motion, &mut atlas).is_err());

    let no_dev_layer = CAMetalLayer::new();
    let mut no_dev_r = MetalRenderer::build_with_context(Ok(Arc::clone(&ctx)), &mut |_, _| {
        MetalPresenter::new_with(Retained::clone(&no_dev_layer), (64, 64), None, &mut |_| {
            Ok(())
        })
        .map(|p| (Some(p), None))
    })
    .expect("no dev r");
    let skip_st = no_dev_r
        .render_first_frame(&dl_empty, &motion, &mut atlas)
        .expect("skipped first");
    assert!(skip_st.skipped);

    let slot_skip = DisplayLinkDrawableSlot::new();
    let skip_layer = CAMetalLayer::new();
    let mut skip_r = MetalRenderer::new_for_layer_with_ctx(
        Ok(Arc::clone(&ctx)),
        Retained::clone(&skip_layer),
        LogicalSize::new(px(64.0), px(64.0)),
        ScaleFactor::ONE,
        Some(Arc::clone(&slot_skip)),
    )
    .expect("skip r");
    let fb_st = skip_r
        .render_first_frame(&dl_empty, &motion, &mut atlas)
        .expect("fallback nextDrawable");
    assert!(!fb_st.skipped);
    let swap_d = skip_layer.nextDrawable().expect("swap drawable");
    slot_skip.store(swap_d, 0.0);
    skip_r.set_frame_damage(RenderDamage::Partial([0, 0, 16, 16]));
    let swap_st = skip_r
        .render_first_frame(&dl_empty, &motion, &mut atlas)
        .expect("swap partial");
    assert!(!swap_st.skipped);

    let prewarm_old = acquire_shared_context(BackendMode::Auto).expect("ctx");
    evict_shared_context(&prewarm_old);
    prewarm_default_metal();
    join_bootstrap_if_running();
    let prewarm_r_ctx = acquire_shared_context(BackendMode::Auto).expect("ctx2");
    let _ = take_prewarmed_parts(&sw_ctx);
    let mut layer_r = MetalRenderer::new_for_layer_with_ctx(
        Ok(Arc::clone(&prewarm_r_ctx)),
        Retained::clone(&layer),
        LogicalSize::new(px(64.0), px(64.0)),
        ScaleFactor::ONE,
        None,
    )
    .expect("for layer prewarmed");
    layer_r.resize(128, 128).expect("layer resize");
    layer_r.trim_idle_resources().expect("layer trim");
    let _ = MetalRenderer::new_for_layer_with_ctx(
        Ok(Arc::clone(&prewarm_r_ctx)),
        Retained::clone(&layer),
        LogicalSize::new(px(64.0), px(64.0)),
        ScaleFactor::ONE,
        None,
    )
    .expect("for layer cold");
    prewarm_default_metal();
    join_bootstrap_if_running();
    assert!(
        MetalRenderer::new_for_layer_with_ops(
            Ok(Arc::clone(&prewarm_r_ctx)),
            Retained::clone(&layer),
            LogicalSize::new(px(64.0), px(64.0)),
            ScaleFactor::ONE,
            None,
            &mut |_, _, _, _, _, _| err_no_adapter(),
        )
        .is_err()
    );
    assert!(
        MetalRenderer::new_for_layer_with_ops(
            Ok(prewarm_r_ctx),
            layer,
            LogicalSize::new(px(64.0), px(64.0)),
            ScaleFactor::ONE,
            None,
            &mut |_, _, _, _, _, _| err_no_adapter(),
        )
        .is_err()
    );
    let mut r_cov = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("cov r");
    let mut dl_oob_clip = DisplayList::default();
    dl_oob_clip.reset([64, 64], Color::hex(0x16161A));
    dl_oob_clip.generation = 1;
    dl_oob_clip.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 999,
        motion_id: 0,
        pad: 0,
    });
    dl_oob_clip.emit_quad(EffectQuad::default());
    dl_oob_clip.quads[0].meta[1] = 1;
    dl_oob_clip.emit_backdrop_blur(BackdropBlurItem {
        rect: [30.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 999,
        motion_id: 0,
        pad: 0,
    });
    let _ = r_cov
        .render_frame(&dl_oob_clip, &motion, &mut atlas)
        .expect("oob clip bd");

    let mut dl_amb_err = DisplayList::default();
    dl_amb_err.reset([64, 64], Color::hex(0x16161A));
    dl_amb_err.generation = 2;
    dl_amb_err.ambient_backdrop = Some(GpuAmbientBackdrop::default());
    for op in 1..=16u64 {
        let mut r_amb = MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("amb err r");
        r_amb.set_fail_encoder_on_op(op);
        let res = r_amb.render_frame(&dl_amb_err, &motion, &mut atlas);
        r_amb.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_bd_cache_err = DisplayList::default();
    dl_bd_cache_err.reset([64, 64], Color::hex(0x16161A));
    dl_bd_cache_err.generation = 3;
    dl_bd_cache_err.push_clip([0.0, 0.0, 64.0, 64.0], [0.0; 4], 0);
    dl_bd_cache_err.emit_quad(EffectQuad::solid(
        [0.0, 0.0, 32.0, 32.0],
        [0.0; 4],
        Color::WHITE.to_premul_linear(),
        0,
        0,
    ));
    dl_bd_cache_err.pop_clip();
    dl_bd_cache_err.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    for op in 1..=32u64 {
        let mut r_bd_oom =
            MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("bd oom r");
        r_bd_oom.tracker_ref().set_fail_on_op(op);
        let res = r_bd_oom.render_frame(&dl_bd_cache_err, &motion, &mut atlas);
        r_bd_oom.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }
    for op in 1..=32u64 {
        let mut r_bd_enc =
            MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("bd enc r");
        r_bd_enc.set_fail_encoder_on_op(op);
        let res = r_bd_enc.render_frame(&dl_bd_cache_err, &motion, &mut atlas);
        r_bd_enc.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_root_bd = DisplayList::default();
    dl_root_bd.reset([64, 64], Color::hex(0x16161A));
    dl_root_bd.generation = 4;
    dl_root_bd.emit_backdrop_blur(BackdropBlurItem {
        rect: [4.0, 4.0, 20.0, 20.0],
        radii: [0.0; 4],
        blur_px: 4.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    for op in 1..=32u64 {
        let mut r_root_bd =
            MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("root bd oom r");
        r_root_bd.tracker_ref().set_fail_on_op(op);
        let res = r_root_bd.render_frame(&dl_root_bd, &motion, &mut atlas);
        r_root_bd.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_sparse = DisplayList::default();
    dl_sparse.reset([256, 256], Color::hex(0x16161A));
    dl_sparse.generation = 5;
    for rect in [
        [0.0, 0.0, 20.0, 20.0],
        [200.0, 200.0, 20.0, 20.0],
        [200.0, 200.0, 20.0, 20.0],
        [200.0, 200.0, 20.0, 20.0],
        [0.0, 0.0, 20.0, 20.0],
    ] {
        dl_sparse.emit_quad(EffectQuad::solid(
            rect,
            [0.0; 4],
            Color::WHITE.to_premul_linear(),
            0,
            0,
        ));
    }
    let mut r_sparse = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("sparse r");
    let _ = r_sparse
        .render_frame(&dl_sparse, &motion, &mut atlas)
        .expect("sparse warmup");
    for op in 1..=32u64 {
        r_sparse.set_frame_damage(RenderDamage::Partial([0, 0, 50, 50]));
        r_sparse.tracker_ref().set_fail_on_op(op);
        let res = r_sparse.render_frame(&dl_sparse, &motion, &mut atlas);
        r_sparse.tracker_ref().set_fail_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let mut dl_trail_layer = DisplayList::default();
    dl_trail_layer.reset([64, 64], Color::hex(0x16161A));
    dl_trail_layer.generation = 6;
    dl_trail_layer.push_layer([0.0, 0.0, 64.0, 64.0], 0.8, 0);
    dl_trail_layer.emit_quad(EffectQuad::solid(
        [4.0, 4.0, 20.0, 20.0],
        [0.0; 4],
        Color::WHITE.to_premul_linear(),
        0,
        0,
    ));
    for op in 1..=32u64 {
        let mut r_trail =
            MetalRenderer::new_headless(64, 64, BackendMode::Auto).expect("trail layer r");
        r_trail.set_fail_encoder_on_op(op);
        let res = r_trail.render_frame(&dl_trail_layer, &motion, &mut atlas);
        r_trail.set_fail_encoder_on_op(0);
        if res.is_ok() {
            break;
        }
    }

    let _ = VecDeque::<u32>::new();
    let _ = StdMutex::new(());
    let _ = Bytes::new();
}

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn verify_macos_platform_seams() {
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    use accesskit::{Action, ActionHandler, ActionRequest, NodeId as AkNodeId, TreeId};
    use objc2::{
        AnyThread, msg_send,
        rc::{Retained, Weak},
        runtime::AnyObject,
    };
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSButton,
        NSEvent, NSEventModifierFlags, NSEventPhase, NSEventType, NSImage,
        NSUnderlineColorAttributeName, NSUnderlineStyle, NSUnderlineStyleAttributeName, NSView,
        NSWindowButton,
    };
    use objc2_core_foundation::{CFNumber, CFRetained, CFRunLoop, CFRunLoopRunResult, CFType};
    use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
    use objc2_foundation::{
        MainThreadMarker, NSAttributedString, NSDictionary, NSNotFound, NSNumber, NSPoint, NSRange,
        NSRect, NSSize, NSString, NSUserDefaults, ns_string,
    };
    use objc2_quartz_core::CAMetalLayer;
    use parley::FontContext;
    use smallvec::SmallVec;

    use crate::{
        error::{EngineError, PlatformError},
        event::{
            Appearance, EditorImeSnapshot, ImeClauseKind, ImeEvent, KeyCode, Modifiers,
            PointerButton, ScrollPhase,
        },
        math::LogicalRect,
        platform::{
            macos::{
                a11y::{
                    MacOsA11yAdapter, QueuedActionHandler, raise_events, retain_autoreleased_array,
                    retain_autoreleased_object, to_accesskit_point,
                },
                chrome::{
                    MACOS_TITLEBAR_HEIGHT, MACOS_TRAFFIC_LIGHT_INSET_LEFT, TitlebarAncestorMetrics,
                    TitlebarDoubleClickAction, TrafficLightButtonMetrics, TrafficLightLayoutPlan,
                    apply_traffic_light_plan, canvas_background_rgb, collect_titlebar_ancestors,
                    compute_centered_delta_x, compute_centered_origin_y,
                    compute_traffic_light_inset_for_span, compute_traffic_light_inset_left,
                    flip_cocoa_y, flip_rect_to_cocoa, is_in_drag_region,
                    measure_window_traffic_light_inset_left_with,
                    measure_window_traffic_light_min_x_with, perform_titlebar_double_click,
                    plan_traffic_light_layout, position_window_traffic_lights_with,
                    resolve_titlebar_double_click_action, system_titlebar_double_click_action,
                },
                clipboard::{
                    MacOsClipboard, PasteboardOps, clipboard_get_text, clipboard_set_text,
                },
                cursor::{
                    MacOsCursorBank, build_ns_cursor_from_svg_with, cursor_pixel_size,
                    cursor_source, linear_premul_rgba_to_srgb_premul_rgba,
                },
                event_loop::{
                    MacOsEventLoop, ModalObserverGuard, acquire_main_run_loop_with,
                    call_modal_observer_raw, compute_elapsed_from_target_presentation_ms,
                    compute_jit_sample_hold_ms, default_activation_policy, default_modal_observer,
                    default_wake_source, hold_run_loop_ms, noop_wake_perform,
                    run_loop_result_timed_out, stealth_activation_policy,
                },
                ime::{
                    MacOsImeAction, MacOsImeState, PendingTitlebarDrag,
                    classify_underline_clause_kind, extract_ns_text_and_clauses,
                    handle_view_mouse_down_with, is_system_menu_equivalent,
                    normalize_replacement_range, record_command_held_key,
                    release_command_held_keys, should_bypass_interpret_key_events,
                    translate_command_selector, translate_macos_keycode, translate_macos_modifiers,
                    utf16_to_byte,
                },
                window::{
                    MacOsHost, MacOsWindow, appearance_from_dark, default_window_origin,
                    diff_modifier_flags, is_on_traffic_light_button_with, is_system_dark_mode,
                    noop_post_create, noop_reveal_window, real_reveal_window, refresh_rate_from_hz,
                    run_desktop_with, set_kytrix_window_repositioning, stealth_post_create,
                    stealth_window_origin, sync_kytrix_window_traffic_lights,
                    sync_weak_window_traffic_lights, translate_other_mouse_button,
                    translate_scroll_phase,
                },
            },
            types::{ChromeLayout, Clipboard, PlatformHost},
        },
        reactive::ReactiveRuntime,
        runtime::types::{
            ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig, WindowDelegate,
        },
        style::{Cursor, LayoutStyle, VisualStyle},
        text::mac_fonts::{
            build_targeted_font_context_from_paths, collect_family_paths_with,
            match_family_descriptors, path_from_cf_value, resolve_core_font_paths_for,
            resolve_core_font_paths_with, targeted_font_context, targeted_font_context_with,
        },
        tree::FocusPolicy,
    };

    let _isolation = HostIsolationGuard::enter();

    let cf_num = CFNumber::new_i32(7);
    let cf_type: CFRetained<CFType> = unsafe { CFRetained::cast_unchecked(cf_num) };
    assert!(path_from_cf_value(cf_type).is_none());
    let mut paths = Vec::new();
    collect_family_paths_with(
        3,
        &mut |i| match i {
            0 => Some(PathBuf::from(
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            )),
            1 => Some(PathBuf::from(
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            )),
            _ => None,
        },
        &mut paths,
    );
    assert_eq!(paths.len(), 1);
    let _ = match_family_descriptors("__KytrixMissingFontFamily__");
    let empty_paths = resolve_core_font_paths_with(&["A", "B"], &mut |_| None);
    assert!(empty_paths.is_empty());
    assert!(build_targeted_font_context_from_paths(&[]).is_none());
    assert!(
        build_targeted_font_context_from_paths(&[PathBuf::from("/nonexistent/font.ttf")]).is_none()
    );
    let resolved = resolve_core_font_paths_for(&["Helvetica Neue", "Menlo"]);
    assert!(!resolved.is_empty());
    let built = build_targeted_font_context_from_paths(&resolved).expect("built font ctx");
    let (_, fell_back_hit) = targeted_font_context_with(Some(&built), &mut FontContext::new);
    assert!(!fell_back_hit);
    let (_, fell_back_miss) = targeted_font_context_with(None, &mut FontContext::new);
    assert!(fell_back_miss);
    let (_, sys_loaded) = targeted_font_context();
    assert!(!sys_loaded);

    assert_eq!(
        resolve_titlebar_double_click_action(Some("Minimize"), true),
        TitlebarDoubleClickAction::Minimize
    );
    assert_eq!(
        resolve_titlebar_double_click_action(Some("Maximize"), true),
        TitlebarDoubleClickAction::Zoom
    );
    assert_eq!(
        resolve_titlebar_double_click_action(None, false),
        TitlebarDoubleClickAction::None
    );
    let _ = system_titlebar_double_click_action(true);
    let (dr, dg, db) = canvas_background_rgb(true);
    let (lr, lg, lb) = canvas_background_rgb(false);
    assert!(dr < lr && dg < lg && db < lb);
    let chrome_rects = ChromeLayout {
        titlebar_height: 40,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: vec![[10, 10, 100, 20]],
    };
    assert!(is_in_drag_region(
        LogicalPoint::new(px(20.0), px(15.0)),
        1.0,
        &chrome_rects
    ));
    assert!(!is_in_drag_region(
        LogicalPoint::new(px(200.0), px(15.0)),
        1.0,
        &chrome_rects
    ));
    let chrome_fallback = ChromeLayout {
        titlebar_height: 40,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    };
    assert!(!is_in_drag_region(
        LogicalPoint::new(px(10.0), px(10.0)),
        1.0,
        &chrome_fallback
    ));
    assert!(is_in_drag_region(
        LogicalPoint::new(px(100.0), px(10.0)),
        1.0,
        &chrome_fallback
    ));
    assert_eq!(flip_cocoa_y(10.0, 100.0), 90.0);
    assert_eq!(
        flip_rect_to_cocoa(5.0, 10.0, 20.0, 12.0, LogicalSize::new(px(100.0), px(80.0))),
        (5.0, 58.0, 20.0, 12.0)
    );

    let theme_bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 600.0));
    let anc_mac15 = [
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 572.0), NSSize::new(800.0, 28.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 572.0), NSSize::new(800.0, 28.0)),
            flipped: false,
        },
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 28.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 28.0)),
            flipped: false,
        },
    ];
    let btns_mac15 = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(7.0, 7.0), NSSize::new(14.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(27.0, 6.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(27.0, 7.0), NSSize::new(14.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(47.0, 6.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(47.0, 7.0), NSSize::new(14.0, 14.0)),
        },
    ];
    assert!(
        plan_traffic_light_layout(0.0, 7.0, 2.0, theme_bounds, false, &anc_mac15, &btns_mac15)
            .is_empty()
    );
    assert!(
        plan_traffic_light_layout(40.0, 7.0, 2.0, theme_bounds, false, &[], &btns_mac15).is_empty()
    );
    assert!(
        plan_traffic_light_layout(40.0, 7.0, 2.0, theme_bounds, false, &anc_mac15, &[]).is_empty()
    );
    let plan15 =
        plan_traffic_light_layout(40.0, 7.0, 2.0, theme_bounds, false, &anc_mac15, &btns_mac15);
    assert!(!plan15.is_empty());
    assert_eq!(plan15.ancestor_frames.len(), 2);
    assert_eq!(plan15.ancestor_frames[0].1.origin.y, 560.0);
    assert_eq!(plan15.ancestor_frames[0].1.size.height, 40.0);
    assert_eq!(plan15.ancestor_frames[1].1.size.height, 40.0);
    assert_eq!(plan15.button_origins.len(), 3);
    assert_eq!(plan15.button_origins[0].1, NSPoint::new(9.0, 12.0));
    assert_eq!(plan15.button_origins[1].1, NSPoint::new(29.0, 12.0));
    assert_eq!(plan15.button_origins[2].1, NSPoint::new(49.0, 12.0));

    let anc_mac15_done = [
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 560.0), NSSize::new(800.0, 40.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 560.0), NSSize::new(800.0, 40.0)),
            flipped: false,
        },
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 40.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 40.0)),
            flipped: false,
        },
    ];
    let btns_mac15_done = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(9.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(9.0, 13.0), NSSize::new(14.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(29.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(29.0, 13.0), NSSize::new(14.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(49.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(49.0, 13.0), NSSize::new(14.0, 14.0)),
        },
    ];
    assert!(
        plan_traffic_light_layout(
            40.0,
            7.0,
            2.0,
            theme_bounds,
            false,
            &anc_mac15_done,
            &btns_mac15_done
        )
        .is_empty()
    );

    let btns_degenerate_x = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(7.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(7.0, 13.0), NSSize::new(0.0, 14.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(47.0, 12.0), NSSize::new(14.0, 16.0)),
            alignment_rect: NSRect::new(NSPoint::new(47.0, 13.0), NSSize::new(0.0, 14.0)),
        },
    ];
    let plan_degen = plan_traffic_light_layout(
        40.0,
        7.0,
        2.0,
        theme_bounds,
        false,
        &anc_mac15_done,
        &btns_degenerate_x,
    );
    assert_eq!(plan_degen.button_origins[0].1, NSPoint::new(9.0, 12.0));
    let btns_zero_w = [TrafficLightButtonMetrics {
        frame: NSRect::new(NSPoint::new(7.0, 12.0), NSSize::new(0.0, 16.0)),
        alignment_rect: NSRect::new(NSPoint::new(7.0, 13.0), NSSize::new(0.0, 14.0)),
    }];
    assert!(
        plan_traffic_light_layout(
            40.0,
            7.0,
            2.0,
            theme_bounds,
            false,
            &anc_mac15_done,
            &btns_zero_w,
        )
        .is_empty()
    );

    let anc_tahoe = [
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 568.0), NSSize::new(800.0, 32.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 568.0), NSSize::new(800.0, 32.0)),
            flipped: true,
        },
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 32.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 32.0)),
            flipped: true,
        },
    ];
    let btns_tahoe = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(12.0, 7.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(12.0, 8.0), NSSize::new(16.0, 16.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(34.0, 7.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(34.0, 8.0), NSSize::new(16.0, 16.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(56.0, 7.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(56.0, 8.0), NSSize::new(16.0, 16.0)),
        },
    ];
    let plan_tahoe =
        plan_traffic_light_layout(40.0, 12.0, 2.0, theme_bounds, true, &anc_tahoe, &btns_tahoe);
    assert_eq!(plan_tahoe.ancestor_frames[0].1.origin.y, 0.0);
    assert_eq!(plan_tahoe.button_origins[0].1, NSPoint::new(12.0, 11.0));

    let btns_in_group = [
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(0.0, 1.0), NSSize::new(16.0, 16.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(22.0, 0.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(22.0, 1.0), NSSize::new(16.0, 16.0)),
        },
        TrafficLightButtonMetrics {
            frame: NSRect::new(NSPoint::new(44.0, 0.0), NSSize::new(16.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(44.0, 1.0), NSSize::new(16.0, 16.0)),
        },
    ];
    let anc_narrow_group = [
        anc_mac15_done[0],
        anc_mac15_done[1],
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(60.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(60.0, 18.0)),
            flipped: false,
        },
    ];
    let plan_narrow = plan_traffic_light_layout(
        40.0,
        7.0,
        2.0,
        theme_bounds,
        false,
        &anc_narrow_group,
        &btns_in_group,
    );
    assert_eq!(plan_narrow.group_move, Some((2, NSPoint::new(9.0, 11.0))));
    let anc_narrow_x_only = [
        anc_mac15_done[0],
        anc_mac15_done[1],
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(7.0, 11.0), NSSize::new(60.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(7.0, 11.0), NSSize::new(60.0, 18.0)),
            flipped: false,
        },
    ];
    let plan_narrow_x = plan_traffic_light_layout(
        40.0,
        7.0,
        2.0,
        theme_bounds,
        false,
        &anc_narrow_x_only,
        &btns_in_group,
    );
    assert_eq!(plan_narrow_x.group_move, Some((2, NSPoint::new(9.0, 11.0))));
    let anc_narrow_done = [
        anc_mac15_done[0],
        anc_mac15_done[1],
        TitlebarAncestorMetrics {
            frame: NSRect::new(NSPoint::new(9.0, 11.0), NSSize::new(60.0, 18.0)),
            alignment_rect: NSRect::new(NSPoint::new(9.0, 11.0), NSSize::new(60.0, 18.0)),
            flipped: false,
        },
    ];
    assert!(
        plan_traffic_light_layout(
            40.0,
            7.0,
            2.0,
            theme_bounds,
            false,
            &anc_narrow_done,
            &btns_in_group
        )
        .is_empty()
    );

    assert_eq!(compute_traffic_light_inset_for_span(54.0, 7.0), 72.0);
    assert_eq!(compute_traffic_light_inset_for_span(60.0, 12.0), 84.0);
    assert_eq!(compute_traffic_light_inset_for_span(40.0, 5.0), 72.0);
    assert_eq!(
        compute_centered_delta_x(7.0, 0.0, 7.0, 7.0, 800.0, 7.0, 2.0),
        0.0
    );
    assert_eq!(
        compute_centered_delta_x(7.0, 54.0, 7.0, 61.0, 800.0, 0.0, 2.0),
        2.0
    );
    assert_eq!(
        compute_centered_delta_x(7.0, 54.0, 7.0, 61.0, 40.0, 7.0, 2.0),
        2.0
    );
    assert_eq!(
        compute_centered_delta_x(7.0, 54.0, 7.0, 61.0, 62.0, 7.0, 2.0),
        1.0
    );
    assert_eq!(
        compute_centered_origin_y(
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(14.0, 18.0)),
            NSRect::new(NSPoint::new(7.0, 7.0), NSSize::new(14.0, 14.0)),
            20.0,
            40.0,
            2.0,
        ),
        12.0
    );
    assert_eq!(
        compute_centered_origin_y(
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(15.0, 15.0)),
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(15.0, 0.0)),
            20.0,
            40.0,
            2.0,
        ),
        12.5
    );
    assert_eq!(
        compute_centered_origin_y(
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(15.0, 15.0)),
            NSRect::new(NSPoint::new(7.0, 6.0), NSSize::new(15.0, 15.0)),
            20.0,
            10.0,
            1.0,
        ),
        13.0
    );
    assert_eq!(
        compute_traffic_light_inset_left(&[], 0.0),
        MACOS_TRAFFIC_LIGHT_INSET_LEFT
    );
    assert_eq!(
        compute_traffic_light_inset_left(
            &[NSRect::new(NSPoint::new(7.0, 12.0), NSSize::new(0.0, 14.0))],
            0.0,
        ),
        MACOS_TRAFFIC_LIGHT_INSET_LEFT
    );
    assert_eq!(
        compute_traffic_light_inset_left(
            &[
                NSRect::new(NSPoint::new(7.0, 12.0), NSSize::new(14.0, 14.0)),
                NSRect::new(NSPoint::new(47.0, 12.0), NSSize::new(14.0, 14.0)),
            ],
            7.0,
        ),
        MACOS_TRAFFIC_LIGHT_INSET_LEFT
    );
    assert_eq!(
        compute_traffic_light_inset_left(
            &[
                NSRect::new(NSPoint::new(14.0, 11.0), NSSize::new(16.0, 16.0)),
                NSRect::new(NSPoint::new(60.0, 11.0), NSSize::new(16.0, 16.0)),
            ],
            0.0,
        ),
        90.0
    );
    assert_eq!(measure_window_traffic_light_min_x_with(&mut |_| None), 0.0);
    assert_eq!(
        measure_window_traffic_light_min_x_with(&mut |_| Some(NSRect::new(
            NSPoint::new(7.0, 12.0),
            NSSize::new(0.0, 14.0)
        ))),
        0.0
    );
    assert_eq!(
        measure_window_traffic_light_inset_left_with(7.0, &mut |_| None),
        MACOS_TRAFFIC_LIGHT_INSET_LEFT
    );

    struct ErrPasteboard;
    impl PasteboardOps for ErrPasteboard {
        fn read_string(&self) -> Option<String> {
            None
        }
        fn write_string(&self, _: &str) -> bool {
            false
        }
    }
    struct OkPasteboard;
    impl PasteboardOps for OkPasteboard {
        fn read_string(&self) -> Option<String> {
            Some(String::from("ok"))
        }
        fn write_string(&self, _: &str) -> bool {
            true
        }
    }
    assert!(clipboard_get_text(&ErrPasteboard).is_err());
    assert!(clipboard_set_text(&ErrPasteboard, "x").is_err());
    assert_eq!(clipboard_get_text(&OkPasteboard).unwrap(), "ok");
    assert!(clipboard_set_text(&OkPasteboard, "x").is_ok());
    let mut cb = MacOsClipboard::new();
    cb.set_text("isolated").expect("set isolated");
    assert_eq!(cb.get_text().expect("get isolated"), "isolated");

    assert_eq!(cursor_pixel_size(ScaleFactor::ONE), 24);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(2.0)), 48);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(3.0)), 72);
    assert_eq!(cursor_pixel_size(ScaleFactor::new(f32::NAN)), 24);
    let mut dst_px = [0u8; 12];
    linear_premul_rgba_to_srgb_premul_rgba(
        &[0, 0, 0, 0, 255, 128, 64, 255, 64, 32, 16, 128],
        &mut dst_px,
    );
    assert_eq!(&dst_px[0..4], &[0, 0, 0, 0]);
    assert_eq!(dst_px[7], 255);
    assert_eq!(dst_px[11], 128);

    assert_eq!(compute_jit_sample_hold_ms(60.0, 1.0, 0.0, false, true), 0.0);
    assert_eq!(
        compute_jit_sample_hold_ms(f64::NAN, 1.0, 0.0, false, false),
        0.0
    );
    assert!(compute_jit_sample_hold_ms(60.0, 1.0, 0.0, false, false) > 0.0);
    assert!(compute_jit_sample_hold_ms(60.0, 1.0, 0.0, true, false) > 0.0);
    assert_eq!(
        compute_jit_sample_hold_ms(60.0, 15.8, 0.0, false, false),
        0.0
    );
    assert_eq!(
        compute_elapsed_from_target_presentation_ms(60.0, None, 0.0, 3.0),
        3.0
    );
    assert!(compute_elapsed_from_target_presentation_ms(60.0, Some(10.010), 10.000, 0.0) > 0.0);
    let _ = (default_activation_policy(), stealth_activation_policy());
    let woken_flag = AtomicBool::new(true);
    let disp_ev = Dispatcher::new();
    hold_run_loop_ms(0.1, &disp_ev, &woken_flag, &|| false);
    hold_run_loop_ms(5.0, &disp_ev, &woken_flag, &|| true);
    hold_run_loop_ms(5.0, &disp_ev, &woken_flag, &|| false);
    woken_flag.store(false, Ordering::SeqCst);
    hold_run_loop_ms(1.0, &disp_ev, &woken_flag, &|| false);
    assert!(!run_loop_result_timed_out(
        objc2_core_foundation::CFRunLoopRunResult::Stopped
    ));
    assert!(
        std::thread::spawn(|| MacOsEventLoop::new(Dispatcher::new()).is_err())
            .join()
            .unwrap()
    );

    assert_eq!(utf16_to_byte("a😀b", 0), 0);
    assert_eq!(utf16_to_byte("a😀b", 1), 1);
    assert_eq!(utf16_to_byte("a😀b", 3), 5);
    assert_eq!(utf16_to_byte("a😀b", 99), 6);
    assert_eq!(
        classify_underline_clause_kind(Some(NSUnderlineStyle::Thick.0), false),
        ImeClauseKind::Target
    );
    assert_eq!(
        classify_underline_clause_kind(Some(NSUnderlineStyle::Single.0), true),
        ImeClauseKind::Converted
    );
    assert_eq!(
        classify_underline_clause_kind(Some(0), false),
        ImeClauseKind::Raw
    );
    assert_eq!(
        classify_underline_clause_kind(None, false),
        ImeClauseKind::Raw
    );
    assert!(normalize_replacement_range(NSRange::new(NSNotFound as usize, 0)).is_none());
    assert_eq!(
        normalize_replacement_range(NSRange::new(2, 3)),
        Some((2, 3))
    );
    let ns_s = NSString::from_str("hello");
    assert_eq!(extract_ns_text_and_clauses(&ns_s).0, "hello");
    let ns_attr = unsafe {
        let key = NSUnderlineStyleAttributeName;
        let val: Retained<AnyObject> =
            Retained::cast_unchecked(NSNumber::new_isize(NSUnderlineStyle::Thick.0));
        let dict = NSDictionary::from_slices(&[key], &[&*val]);
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &ns_s,
            Some(&dict),
        )
    };
    let (attr_txt, attr_clauses) = extract_ns_text_and_clauses(&ns_attr);
    assert_eq!(attr_txt, "hello");
    assert_eq!(attr_clauses.len(), 1);
    let ns_color_attr = unsafe {
        let key = NSUnderlineColorAttributeName;
        let val: Retained<AnyObject> = Retained::cast_unchecked(NSNumber::new_isize(1));
        let dict = NSDictionary::from_slices(&[key], &[&*val]);
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &ns_s,
            Some(&dict),
        )
    };
    assert!(extract_ns_text_and_clauses(&ns_color_attr).1.is_empty());
    let ns_img = NSImage::new();
    assert!(extract_ns_text_and_clauses(&ns_img).0.is_empty());

    let mut ime = MacOsImeState::default();
    assert!(ime.discard_marked_text().is_none());
    assert!(ime.attributed_substring_range(0, 5).is_none());
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(0.0), px(0.0))),
        NSNotFound as usize
    );
    let snap = EditorImeSnapshot {
        editor_id: 1,
        text: String::from("abc"),
        caret_rect: LogicalRect::new(px(20.0), px(30.0), px(2.0), px(18.0)),
    };
    let out1 = ime.sync_snapshot(Some(&snap));
    assert!(out1.should_invalidate_coords);
    assert!(!out1.should_discard_marked);
    assert!(matches!(
        ime.apply_action(MacOsImeAction::SetMarkedText {
            text: String::from("nihao"),
            sel_loc_utf16: 0,
            sel_len_utf16: 5,
            replace_range_utf16: Some((0, 1)),
            clauses: SmallVec::new(),
        }),
        InputKind::Ime(ImeEvent::Preedit(_))
    ));
    assert!(ime.has_marked_text());
    assert_eq!(
        ime.attributed_substring_range(1, 3).map(|s| s.0),
        Some("iha")
    );
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(5.0), px(35.0))),
        0
    );
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(40.0), px(35.0))),
        5
    );
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(40.0), px(100.0))),
        NSNotFound as usize
    );
    assert!(matches!(ime.discard_marked_text(), Some(ImeEvent::Cancel)));
    assert_eq!(
        ime.character_index_for_point_in_view(LogicalPoint::new(px(5.0), px(35.0))),
        0
    );
    assert!(matches!(
        ime.set_marked_text("", 0, 0, None, SmallVec::new()),
        ImeEvent::Preedit(_)
    ));
    let _ = ime.apply_action(MacOsImeAction::UnmarkText);
    let _ = ime.apply_action(MacOsImeAction::InsertText {
        text: String::from("你好"),
        replace_range_utf16: None,
    });
    let _ = ime.apply_action(MacOsImeAction::CommandSelector {
        selector: String::from("deleteBackward:"),
        key_code: 51,
        repeat: false,
        modifiers: Modifiers::empty(),
    });
    let _ = ime.candidate_rect_cocoa(LogicalSize::new(px(200.0), px(200.0)));
    let snap2 = EditorImeSnapshot {
        editor_id: 2,
        text: String::from("xyz"),
        caret_rect: LogicalRect::new(px(25.0), px(30.0), px(2.0), px(18.0)),
    };
    let _ = ime.set_marked_text("pre", 0, 1, None, SmallVec::new());
    let out2 = ime.sync_snapshot(Some(&snap2));
    assert!(out2.should_discard_marked);
    let _ = ime.sync_snapshot(None);

    for sel_name in [
        "deleteBackward:",
        "deleteWordBackward:",
        "deleteToBeginningOfLine:",
        "deleteForward:",
        "deleteWordForward:",
        "deleteToEndOfLine:",
        "insertNewline:",
        "insertTab:",
        "insertBacktab:",
        "cancelOperation:",
        "moveLeft:",
        "moveLeftAndModifySelection:",
        "moveWordLeft:",
        "moveWordLeftAndModifySelection:",
        "moveRight:",
        "moveRightAndModifySelection:",
        "moveWordRight:",
        "moveWordRightAndModifySelection:",
        "moveUp:",
        "moveUpAndModifySelection:",
        "moveDown:",
        "moveDownAndModifySelection:",
        "moveToBeginningOfLine:",
        "moveToBeginningOfLineAndModifySelection:",
        "moveToEndOfLine:",
        "moveToEndOfLineAndModifySelection:",
        "pageUp:",
        "pageUpAndModifySelection:",
        "pageDown:",
        "pageDownAndModifySelection:",
        "selectAll:",
        "unknownSelector:",
    ] {
        let _ = translate_command_selector(sel_name, 0, false, Modifiers::empty());
    }
    assert!(is_system_menu_equivalent(KeyCode::KeyQ, Modifiers::META));
    assert!(!is_system_menu_equivalent(KeyCode::KeyA, Modifiers::META));
    assert!(should_bypass_interpret_key_events(
        true,
        false,
        Modifiers::META
    ));
    assert!(!should_bypass_interpret_key_events(
        true,
        true,
        Modifiers::META
    ));
    let _ = translate_macos_modifiers(
        NSEventModifierFlags::Shift
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option
            | NSEventModifierFlags::Command,
    );
    for kc in [
        0u16, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
        48, 49, 50, 51, 53, 54, 55, 56, 58, 59, 60, 61, 62, 65, 67, 69, 71, 75, 76, 78, 81, 82, 83,
        84, 85, 86, 87, 88, 89, 91, 92, 96, 97, 98, 99, 100, 101, 103, 109, 111, 114, 115, 116,
        117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 250,
    ] {
        let _ = translate_macos_keycode(kc);
    }
    let mut held = Vec::new();
    record_command_held_key(&mut held, KeyCode::KeyC, true, Modifiers::META);
    record_command_held_key(&mut held, KeyCode::KeyC, false, Modifiers::META);
    record_command_held_key(&mut held, KeyCode::KeyV, true, Modifiers::META);
    let mut out_rel = Vec::new();
    release_command_held_keys(&mut held, Modifiers::empty(), &mut out_rel);
    assert_eq!(out_rel.len(), 1);

    assert_eq!(
        translate_scroll_phase(NSEventPhase::Began, NSEventPhase::None),
        ScrollPhase::Begin
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Ended, NSEventPhase::None),
        ScrollPhase::End
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Changed, NSEventPhase::Changed),
        ScrollPhase::Momentum
    );
    assert_eq!(
        translate_scroll_phase(NSEventPhase::Changed, NSEventPhase::None),
        ScrollPhase::Update
    );
    assert_eq!(translate_other_mouse_button(2).0, PointerButton::Middle);
    assert_eq!(translate_other_mouse_button(3).0, PointerButton::Back);
    assert_eq!(translate_other_mouse_button(4).0, PointerButton::Forward);
    assert_eq!(translate_other_mouse_button(5).0, PointerButton::Other(5));
    let _ = diff_modifier_flags(
        Modifiers::empty(),
        Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::META,
        60,
    );
    let _ = diff_modifier_flags(
        Modifiers::SHIFT | Modifiers::CTRL | Modifiers::ALT | Modifiers::META,
        Modifiers::empty(),
        62,
    );
    let _ = diff_modifier_flags(Modifiers::empty(), Modifiers::CTRL | Modifiers::ALT, 61);
    let _ = diff_modifier_flags(Modifiers::empty(), Modifiers::META, 54);
    let _ = (
        is_system_dark_mode(),
        default_window_origin(),
        stealth_window_origin(),
    );

    raise_events(None);
    let _ = to_accesskit_point(NSPoint::new(10.0, 20.0));
    unsafe {
        assert!(retain_autoreleased_array(std::ptr::null_mut()).is_none());
        assert!(retain_autoreleased_object(std::ptr::null_mut()).is_none());
    }

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let all_cursors = [
        Cursor::Default,
        Cursor::Pointer,
        Cursor::Text,
        Cursor::Grab,
        Cursor::Grabbing,
        Cursor::ResizeNwse,
        Cursor::ResizeNesw,
        Cursor::ResizeNs,
        Cursor::ResizeEw,
        Cursor::Crosshair,
        Cursor::Move,
        Cursor::NotAllowed,
        Cursor::RowResize,
    ];
    let mut bank = MacOsCursorBank::default();
    for &c in &all_cursors {
        let _ = cursor_source(c);
        let _ = bank.resolve(c, ScaleFactor::ONE);
        let _ = bank.resolve(c, ScaleFactor::ONE);
    }
    bank.apply(Cursor::ResizeNwse, ScaleFactor::new(2.0));
    for c in [Cursor::Default, Cursor::ResizeNwse] {
        if let crate::platform::macos::cursor::CursorSource::Svg(svg) = cursor_source(c) {
            let _ = build_ns_cursor_from_svg_with(svg, 24, &mut |_, _| None);
        }
    }
    let ev_loop = MacOsEventLoop::new(Dispatcher::new()).expect("event loop");
    let _ = ev_loop.dispatcher();
    unsafe {
        noop_wake_perform(std::ptr::null_mut());
        call_modal_observer_raw(std::ptr::null_mut());
    }
    assert!(acquire_main_run_loop_with(&mut || None, &mut CFRunLoop::current).is_some());
    assert!(acquire_main_run_loop_with(&mut || None, &mut || None).is_none());
    assert!(
        MacOsEventLoop::new_with(Dispatcher::new(), &mut || None, &mut default_wake_source)
            .is_err()
    );
    assert!(
        MacOsEventLoop::new_with(Dispatcher::new(), &mut CFRunLoop::current, &mut |_| None,)
            .is_err()
    );
    let cur_rl = CFRunLoop::current().expect("current run loop");
    let obs_modal = Arc::new(AtomicBool::new(false));
    let slot_cell = std::rc::Rc::new(std::cell::Cell::new(
        std::ptr::null_mut::<std::ffi::c_void>(),
    ));
    let obs_calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let slot_cb = std::rc::Rc::clone(&slot_cell);
    let calls_cb = std::rc::Rc::clone(&obs_calls);
    let mut obs_cb = move || {
        let next = calls_cb.get() + 1;
        calls_cb.set(next);
        if next == 1 {
            unsafe {
                call_modal_observer_raw(slot_cb.get());
            }
        }
    };
    assert!(
        ModalObserverGuard::enter_with(
            &cur_rl,
            Arc::clone(&obs_modal),
            &mut obs_cb as *mut dyn FnMut(),
            &mut |_| None,
        )
        .is_none()
    );
    let mut obs_guard = ModalObserverGuard::enter(
        &cur_rl,
        Arc::clone(&obs_modal),
        &mut obs_cb as *mut dyn FnMut(),
    )
    .expect("modal guard");
    slot_cell.set(obs_guard.slot_ptr());
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 0);
    obs_modal.store(true, Ordering::SeqCst);
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 2);
    obs_guard.deactivate();
    unsafe {
        call_modal_observer_raw(obs_guard.slot_ptr());
    }
    assert_eq!(obs_calls.get(), 2);
    drop(obs_guard);

    ev_loop.wait_for_next_frame_with(false, 1.0, &|| false, &|| true, &|_| {});
    ev_loop.wait_for_next_frame_with(true, 1.0, &|| true, &|| false, &|_| {});
    ev_loop.wait_for_next_frame_with(true, 2.0, &|| false, &|| false, &|_| {});
    ev_loop.wait_for_next_frame_with_ops(
        false,
        5.0,
        &|| false,
        &|| false,
        &|_| {},
        &mut std::time::Instant::now,
        &mut |_| CFRunLoopRunResult::TimedOut,
    );
    let op_t0 = std::time::Instant::now();
    let mut op_now_calls = 0usize;
    ev_loop.wait_for_next_frame_with_ops(
        true,
        5.0,
        &|| false,
        &|| false,
        &|_| {},
        &mut || {
            op_now_calls += 1;
            if op_now_calls <= 2 {
                op_t0
            } else {
                op_t0 + std::time::Duration::from_millis(50)
            }
        },
        &mut |_| CFRunLoopRunResult::HandledSource,
    );

    assert_eq!(refresh_rate_from_hz(f64::NAN), 60.0);
    assert_eq!(refresh_rate_from_hz(120.0), 120.0);
    assert_eq!(appearance_from_dark(true), Appearance::Dark);
    assert_eq!(appearance_from_dark(false), Appearance::Light);
    assert!(!is_on_traffic_light_button_with(
        NSPoint::new(10.0, 10.0),
        &mut |_| None
    ));
    assert!(!is_on_traffic_light_button_with(
        NSPoint::new(100.0, 100.0),
        &mut |_| Some(NSRect::new(
            NSPoint::new(10.0, 10.0),
            NSSize::new(12.0, 12.0)
        ))
    ));
    assert!(is_on_traffic_light_button_with(
        NSPoint::new(15.0, 15.0),
        &mut |_| Some(NSRect::new(
            NSPoint::new(10.0, 10.0),
            NSSize::new(12.0, 12.0)
        ))
    ));

    let cfg = WindowConfig {
        title: String::from("mac-seams"),
        size: LogicalSize::new(px(300.0), px(200.0)),
        min_size: Some(LogicalSize::new(px(100.0), px(80.0))),
        max_size: Some(LogicalSize::new(px(800.0), px(600.0))),
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
    };
    assert!(
        std::thread::spawn(
            || MacOsWindow::create(&WindowConfig::default(), Dispatcher::new()).is_err()
        )
        .join()
        .unwrap()
    );
    let mut mac_win = MacOsWindow::create(&cfg, Dispatcher::new()).expect("mac win");
    mac_win.update_refresh_rate(f64::NAN);
    mac_win.update_refresh_rate(120.0);
    mac_win.reveal_after_first_present_with(&|_| true);
    mac_win.reveal_after_first_present();
    mac_win.attach_display_link();
    mac_win.update_refresh_rate(120.0);
    let _ = mac_win.metal_layer();
    let _ = mac_win.display_link_slot();
    mac_win.set_display_link_paused(false);
    mac_win.set_display_link_paused(true);
    let _ = mac_win.has_display_link_drawable();
    mac_win.set_in_modal_loop(true);
    assert!(mac_win.is_in_modal_loop());
    mac_win.set_in_modal_loop(false);
    assert!(!mac_win.is_in_modal_loop());
    let cur_dark = is_system_dark_mode();
    mac_win.notify_appearance(cur_dark);
    mac_win.notify_appearance(!cur_dark);
    mac_win.notify_appearance(!cur_dark);
    mac_win.notify_appearance(cur_dark);
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: 0,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    mac_win.set_chrome_layout(chrome_fallback);
    mac_win.set_cursor(Cursor::Pointer);
    mac_win.set_cursor(Cursor::Pointer);
    mac_win.set_dark_mode(false);
    mac_win.set_dark_mode(true);
    mac_win.set_dark_mode(!is_system_dark_mode());
    let dpr_scale = f64::from(mac_win.scale_factor().value().max(1.0));
    let assert_traffic_lights_centered =
        |w: &crate::platform::macos::window::KytrixWindow,
         expected_titlebar_h: f64,
         inset_left: f64| {
            let win_h = w.frame().size.height;
            let mut ys = Vec::new();
            let mut min_x = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            for kind in [
                NSWindowButton::CloseButton,
                NSWindowButton::MiniaturizeButton,
                NSWindowButton::ZoomButton,
            ] {
                let btn = w.standardWindowButton(kind).expect("std btn");
                let align_bounds = btn.alignmentRectForFrame(btn.bounds());
                let in_win = btn.convertRect_toView(align_bounds, None);
                let mid_from_top = win_h - (in_win.origin.y + in_win.size.height * 0.5);
                assert!(
                    (mid_from_top - expected_titlebar_h * 0.5).abs() <= 0.51,
                    "button {kind:?} mid_from_top={mid_from_top} expected={}",
                    expected_titlebar_h * 0.5
                );
                min_x = min_x.min(in_win.origin.x);
                max_x = max_x.max(in_win.origin.x + in_win.size.width);
                ys.push(in_win.origin.y);
            }
            assert!((ys[0] - ys[1]).abs() <= 0.01 && (ys[1] - ys[2]).abs() <= 0.01);
            let left_margin = min_x;
            let right_margin = inset_left - max_x;
            assert!(
                (left_margin - right_margin).abs() <= 0.51,
                "horizontal centering left={left_margin} right={right_margin} inset={inset_left}"
            );
        };
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: (f64::from(MACOS_TITLEBAR_HEIGHT) * dpr_scale).round() as i32,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    let measured_inset = f64::from(mac_win.traffic_light_inset_left());
    assert!(measured_inset >= f64::from(MACOS_TRAFFIC_LIGHT_INSET_LEFT));
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    sync_weak_window_traffic_lights(&Weak::default());
    set_kytrix_window_repositioning(mac_win.kytrix_window(), true);
    sync_kytrix_window_traffic_lights(mac_win.kytrix_window());
    set_kytrix_window_repositioning(mac_win.kytrix_window(), false);
    mac_win.kytrix_window().setFrame_display(
        NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(340.0, 220.0)),
        false,
    );
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.kytrix_window().setFrame_display_animate(
        NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(300.0, 200.0)),
        false,
        false,
    );
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.set_title("mac-seams-title");
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.kytrix_window().orderOut(None);
    mac_win.kytrix_window().orderFront(None);
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.kytrix_window().layoutIfNeeded();
    mac_win.kytrix_window().update();
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: 0,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: (48.0 * dpr_scale).round() as i32,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    assert_traffic_lights_centered(mac_win.kytrix_window(), 48.0, measured_inset);
    mac_win.set_chrome_layout(ChromeLayout {
        titlebar_height: (f64::from(MACOS_TITLEBAR_HEIGHT) * dpr_scale).round() as i32,
        resize_border: 0,
        maximize_button_rect: None,
        drag_rects: Vec::new(),
    });
    assert_traffic_lights_centered(
        mac_win.kytrix_window(),
        f64::from(MACOS_TITLEBAR_HEIGHT),
        measured_inset,
    );
    mac_win.set_title("mac-seams");

    let kw = mac_win.kytrix_window();
    let root_v = NSView::new(mtm);
    let cont_v = NSView::new(mtm);
    let grp_v = NSView::new(mtm);
    let btn_v = NSView::new(mtm);
    let detached_v = NSView::new(mtm);
    root_v.addSubview(&cont_v);
    cont_v.addSubview(&grp_v);
    assert!(collect_titlebar_ancestors(Retained::clone(&root_v), &root_v).is_none());
    assert!(collect_titlebar_ancestors(Retained::clone(&detached_v), &root_v).is_none());
    let collected = collect_titlebar_ancestors(Retained::clone(&grp_v), &root_v).expect("chain");
    assert_eq!(collected.len(), 2);
    let mut synth_plan = TrafficLightLayoutPlan::default();
    synth_plan.ancestor_frames.push((
        0,
        NSRect::new(NSPoint::new(0.0, 10.0), NSSize::new(100.0, 40.0)),
    ));
    synth_plan.group_move = Some((1, NSPoint::new(12.0, 11.0)));
    synth_plan.button_origins.push((0, NSPoint::new(7.0, 12.0)));
    apply_traffic_light_plan(&[&cont_v, &grp_v], &[&btn_v], &synth_plan);
    assert_eq!(cont_v.frame().size.height, 40.0);
    assert_eq!(grp_v.frame().origin, NSPoint::new(12.0, 11.0));
    assert_eq!(btn_v.frame().origin, NSPoint::new(7.0, 12.0));

    let detached_btn = NSButton::new(mtm);
    let detached_host = NSView::new(mtm);
    let detached_host_btn = NSButton::new(mtm);
    detached_host.addSubview(&detached_host_btn);
    let unrelated_theme = NSView::new(mtm);
    assert!(!position_window_traffic_lights_with(
        kw,
        0.0,
        7.0,
        false,
        &mut |_| None,
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        true,
        &mut |_| None,
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |_| None,
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |kind| (kind == NSWindowButton::CloseButton).then(|| Retained::clone(&detached_btn)),
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |kind| (kind == NSWindowButton::CloseButton)
            .then(|| Retained::clone(&detached_host_btn)),
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |kind| kw.standardWindowButton(kind),
        &mut || None,
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        40.0,
        7.0,
        false,
        &mut |kind| kw.standardWindowButton(kind),
        &mut || Some(Retained::clone(&unrelated_theme)),
    ));
    assert!(!position_window_traffic_lights_with(
        kw,
        f64::from(MACOS_TITLEBAR_HEIGHT),
        7.0,
        false,
        &mut |kind| kw.standardWindowButton(kind),
        &mut || kw.contentView().and_then(|cv| unsafe { cv.superview() }),
    ));
    mac_win.sync_ime_state_with(Some(&snap), None);
    mac_win.sync_ime_state(Some(&snap));
    mac_win.sync_ime_state(None);
    let mut app_w = App::new();
    let wid_w = app_w.create_window("a11y", cfg.size, ScaleFactor::ONE);
    {
        let w = app_w.window_mut(wid_w).unwrap();
        let r_n = w.root();
        let b_n = w
            .create_box(r_n, LayoutStyle::default(), VisualStyle::default())
            .unwrap();
        w.set_focus_policy(b_n, FocusPolicy::TabStop);
        assert!(!w.is_popup_root(b_n));
    }

    let q_disp = Dispatcher::new();
    let mut q_handler = QueuedActionHandler {
        queue: std::sync::Arc::new(parking_lot::Mutex::new(Vec::new())),
        dispatcher: q_disp,
    };
    q_handler.do_action(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: AkNodeId(1),
        data: None,
    });
    assert_eq!(q_handler.queue.lock().len(), 1);

    fn find_kytrix_window(app: &NSApplication, title: &str) -> Retained<objc2_app_kit::NSWindow> {
        app.windows()
            .iter()
            .filter(|w| w.title().to_string() == title)
            .last()
            .expect("kytrix ns win")
    }
    let ns_win = find_kytrix_window(&app, &cfg.title);
    noop_post_create(&ns_win);
    noop_reveal_window(&ns_win);
    stealth_post_create(&ns_win);
    real_reveal_window(&ns_win);
    ns_win.orderOut(None);
    perform_titlebar_double_click(&ns_win, false);
    fn restore_user_default(
        defaults: &NSUserDefaults,
        key: &NSString,
        val: Option<Retained<AnyObject>>,
    ) {
        unsafe {
            if let Some(v) = val {
                defaults.setObject_forKey(Some(&v), key);
            } else {
                defaults.removeObjectForKey(key);
            }
        }
    }
    let defaults = NSUserDefaults::standardUserDefaults();
    let dbl_key = ns_string!("AppleActionOnDoubleClick");
    let prev_dbl = defaults.objectForKey(dbl_key);
    let max_str = NSString::from_str("Maximize");
    unsafe {
        defaults.setObject_forKey(Some(&max_str), dbl_key);
    }
    let some_prev = defaults.objectForKey(dbl_key);
    assert!(some_prev.is_some());
    perform_titlebar_double_click(&ns_win, true);
    ns_win.setFrame_display(
        NSRect::new(NSPoint::new(-20000.0, -20000.0), NSSize::new(300.0, 200.0)),
        false,
    );
    let min_str = NSString::from_str("Minimize");
    unsafe {
        defaults.setObject_forKey(Some(&min_str), dbl_key);
    }
    perform_titlebar_double_click(&ns_win, true);
    let missing_key = ns_string!("KytrixTestMissingUserDefaultKey");
    let none_prev = defaults.objectForKey(missing_key);
    assert!(none_prev.is_none());
    restore_user_default(&defaults, dbl_key, some_prev);
    restore_user_default(&defaults, missing_key, none_prev);
    restore_user_default(&defaults, dbl_key, prev_dbl);
    unsafe {
        for name in [NSAppearanceNameAqua, NSAppearanceNameDarkAqua] {
            app.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        }
    }
    app.setAppearance(None);
    mac_win.sync_a11y(app_w.window_mut(wid_w).unwrap());
    let view = ns_win.contentView().expect("content view");
    let _ = ns_win.makeFirstResponder(Some(&view));
    unsafe {
        let _: bool = msg_send![&*view, acceptsFirstResponder];
        let can_move: bool = msg_send![&*view, mouseDownCanMoveWindow];
        assert!(!can_move);
        let first_mouse: bool = msg_send![&*view, acceptsFirstMouse: None::<&NSEvent>];
        assert!(first_mouse);
        let _: bool = msg_send![&*view, isAccessibilityElement];
        let _: Option<Retained<objc2_foundation::NSArray>> =
            msg_send![&*view, accessibilityChildren];
        let _: Option<Retained<AnyObject>> = msg_send![&*view, accessibilityFocusedUIElement];
        let _: Option<Retained<AnyObject>> =
            msg_send![&*view, accessibilityHitTest: NSPoint::new(10.0, 10.0)];
        let _: () = msg_send![&*view, viewDidChangeEffectiveAppearance];
        let _: () = msg_send![&*view, resetCursorRects];
        mac_win.sync_a11y(app_w.window_mut(wid_w).unwrap());
        let _ = mac_win.drain_a11y_actions();

        mac_win.sync_ime_state(Some(&snap));
        let marked_s = NSString::from_str("ab");
        let marked_obj: &AnyObject = &marked_s;
        let _: () = msg_send![
            &*view,
            setMarkedText: marked_obj,
            selectedRange: NSRange::new(0, 1),
            replacementRange: NSRange::new(0, 0)
        ];
        mac_win.sync_ime_state(Some(&snap));
        let _: () = msg_send![
            &*view,
            setMarkedText: marked_obj,
            selectedRange: NSRange::new(0, 1),
            replacementRange: NSRange::new(0, 0)
        ];
        let _: () = msg_send![&*view, doCommandBySelector: objc2::sel!(noop:)];
        let _ = mac_win.drain_inputs();
        let mut actual_r = NSRange::new(0, 0);
        let _: objc2_foundation::NSRect = msg_send![
            &*view,
            firstRectForCharacterRange: NSRange::new(0, 1),
            actualRange: &mut actual_r as *mut NSRange
        ];
        let _: Option<Retained<NSAttributedString>> = msg_send![
            &*view,
            attributedSubstringForProposedRange: NSRange::new(0, 2),
            actualRange: &mut actual_r as *mut NSRange
        ];
        let _: Option<Retained<NSAttributedString>> = msg_send![
            &*view,
            attributedSubstringForProposedRange: NSRange::new(0, 2),
            actualRange: std::ptr::null_mut::<NSRange>()
        ];
        let f1_empty = NSString::from_str("");
        let f1_ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            &f1_empty,
            &f1_empty,
            false,
            122,
        )
        .expect("f1 ev");
        let _ = mac_win.handle_ns_event(&f1_ev);
        let ch_a = NSString::from_str("a");
        let ime_kev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            0,
            None,
            &ch_a,
            &ch_a,
            false,
            0,
        )
        .expect("ime kev");
        assert!(mac_win.handle_ns_event_with(&ime_kev, &mut |_, _| {}));
        assert!(mac_win.handle_ns_event_with(&ime_kev, &mut |v, _| {
            let ins = NSString::from_str("x");
            let _: () = msg_send![
                v,
                insertText: &*ins,
                replacementRange: NSRange::new(NSNotFound as usize, 0)
            ];
        }));
        mac_win.sync_ime_state(Some(&snap2));
        mac_win.sync_ime_state(None);
    }
    let win_num = ns_win.windowNumber();
    let tl_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(14.0, 180.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        1,
        1.0,
    )
    .expect("tl ev");
    let _ = mac_win.handle_ns_event(&tl_ev);
    let drag_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 188.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        1,
        1.0,
    )
    .expect("drag ev");
    assert!(!mac_win.handle_ns_event(&drag_ev));
    unsafe {
        let _: () = msg_send![&*view, mouseDown: &*drag_ev];
    }
    let drag_zero_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 188.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("drag zero ev");
    assert!(!mac_win.handle_ns_event(&drag_zero_ev));
    unsafe {
        let _: () = msg_send![&*view, mouseDown: &*drag_zero_ev];
    }
    let drag_dbl_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 188.0),
        NSEventModifierFlags::empty(),
        0.0,
        win_num,
        None,
        0,
        2,
        1.0,
    )
    .expect("drag dbl ev");
    assert!(!mac_win.handle_ns_event(&drag_dbl_ev));
    let drag_cmd_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(140.0, 188.0),
        NSEventModifierFlags::Command,
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("drag cmd ev");
    let act_count = std::cell::Cell::new(0usize);
    let mut bump_act = |_: &objc2_app_kit::NSWindow| act_count.set(act_count.get() + 1);
    handle_view_mouse_down_with(&ns_win, &drag_zero_ev, None, false, &mut bump_act);
    assert_eq!(act_count.get(), 1);
    handle_view_mouse_down_with(&ns_win, &drag_zero_ev, None, true, &mut bump_act);
    assert_eq!(act_count.get(), 1);
    handle_view_mouse_down_with(
        &ns_win,
        &drag_cmd_ev,
        Some(PendingTitlebarDrag::WindowDrag),
        false,
        &mut bump_act,
    );
    assert_eq!(act_count.get(), 1);
    handle_view_mouse_down_with(
        &ns_win,
        &drag_dbl_ev,
        Some(PendingTitlebarDrag::DoubleClick { resizable: false }),
        true,
        &mut bump_act,
    );
    assert_eq!(act_count.get(), 1);
    let move_ev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::MouseMoved,
        NSPoint::new(20.0, 20.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("move ev");
    unsafe {
        let _: () = msg_send![&*view, mouseEntered: &*move_ev];
        let _: () = msg_send![&*view, mouseEntered: &*move_ev];
        let _: () = msg_send![&*view, cursorUpdate: &*move_ev];
        let _: () = msg_send![&*view, mouseExited: &*move_ev];
        let _: () = msg_send![&*view, mouseExited: &*move_ev];
    }
    let cg_zero_scroll =
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, 0, 0, 0)
            .expect("cg zero scroll");
    let zero_scroll_ev = NSEvent::eventWithCGEvent(&cg_zero_scroll).expect("zero scroll ev");
    let _ = mac_win.handle_ns_event(&zero_scroll_ev);
    for (ty, kc, flags) in [
        (NSEventType::KeyUp, 0u16, NSEventModifierFlags::Command),
        (NSEventType::KeyDown, 0u16, NSEventModifierFlags::Command),
        (NSEventType::KeyDown, 12u16, NSEventModifierFlags::Command),
        (NSEventType::KeyDown, 0u16, NSEventModifierFlags::empty()),
    ] {
        let ch = NSString::from_str("a");
        let kev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            ty,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &ch,
            &ch,
            false,
            kc,
        )
        .expect("kev");
        unsafe {
            let _: bool = msg_send![&*view, performKeyEquivalent: &*kev];
        }
        let _ = mac_win.handle_ns_event(&kev);
    }
    let l_down = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDown,
        NSPoint::new(50.0, 50.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("l down");
    let l_up = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseUp,
        NSPoint::new(50.0, 50.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        1,
        1.0,
    )
    .expect("l up");
    let _ = mac_win.handle_ns_event(&l_down);
    for btn in [2isize, 3, 4] {
        for ty in [NSEventType::OtherMouseDown, NSEventType::OtherMouseUp] {
            let mev = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                ty,
                NSPoint::new(50.0, 50.0),
                NSEventModifierFlags::empty(),
                0.0,
                0,
                None,
                btn,
                1,
                1.0,
            )
            .expect("mev");
            let _ = mac_win.handle_ns_event(&mev);
        }
    }
    let _ = mac_win.handle_ns_event(&l_up);
    for flags in [NSEventModifierFlags::Command, NSEventModifierFlags::empty()] {
        let fev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::FlagsChanged,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            0,
            None,
            &NSString::from_str(""),
            &NSString::from_str(""),
            false,
            55,
        )
        .expect("fev");
        let _ = mac_win.handle_ns_event(&fev);
    }
    let del = ns_win.delegate().expect("window delegate");
    let notif = unsafe {
        objc2_foundation::NSNotification::notificationWithName_object(
            objc2_foundation::ns_string!("KytrixTestNotif"),
            Some(&ns_win),
        )
    };
    let notif_none = unsafe {
        objc2_foundation::NSNotification::notificationWithName_object(
            objc2_foundation::ns_string!("KytrixTestNotifNone"),
            None::<&AnyObject>,
        )
    };
    unsafe {
        let _: () = msg_send![&*del, windowWillStartLiveResize: &*notif];
        assert!(mac_win.is_in_modal_loop());
        let _: () = msg_send![&*del, windowDidResize: &*notif];
        let _: () = msg_send![&*del, windowDidResize: &*notif_none];
        assert!(mac_win.pending_geometry().is_some());
        let _: () = msg_send![&*del, windowDidChangeBackingProperties: &*notif];
        let _: () = msg_send![&*del, windowDidChangeBackingProperties: &*notif_none];
        let _: () = msg_send![&*del, windowDidChangeScreen: &*notif];
        let _: () = msg_send![&*del, windowDidChangeScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidMiniaturize: &*notif];
        let _: () = msg_send![&*del, windowDidDeminiaturize: &*notif];
        let _: () = msg_send![&*del, windowDidEnterFullScreen: &*notif];
        let _: () = msg_send![&*del, windowDidEnterFullScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidExitFullScreen: &*notif];
        let _: () = msg_send![&*del, windowDidExitFullScreen: &*notif_none];
        let _: () = msg_send![&*del, windowDidBecomeKey: &*notif];
        let _ = mac_win.handle_ns_event(&l_down);
        mac_win.sync_ime_state(Some(&snap));
        let marked_s2 = NSString::from_str("xy");
        let marked_obj2: &AnyObject = &marked_s2;
        let _: () = msg_send![
            &*view,
            setMarkedText: marked_obj2,
            selectedRange: NSRange::new(0, 1),
            replacementRange: NSRange::new(0, 0)
        ];
        let _: () = msg_send![&*del, windowDidResignKey: &*notif];
        let _: () = msg_send![&*del, windowDidEndLiveResize: &*notif];
        let close_ret: bool = msg_send![&*del, windowShouldClose: &*ns_win];
        assert!(!close_ret);
        assert!(mac_win.close_requested());
    }
    let _ = mac_win.drain_inputs();
    ns_win.setContentView(None);
    unsafe {
        let _: () = msg_send![&*view, mouseDown: &*drag_zero_ev];
    }
    ns_win.setContentView(Some(&view));
    mac_win.close();
    mac_win.drop_with(None);
    drop(mac_win);

    let non_res_cfg = WindowConfig {
        title: String::from("mac-seams-nr"),
        resizable: false,
        borderless_chrome: false,
        ..cfg
    };
    let mut non_res_win = MacOsWindow::create(&non_res_cfg, Dispatcher::new()).expect("non res");
    non_res_win.reveal_after_first_present_with(&|_| false);
    let nr_ns_win = find_kytrix_window(&app, &non_res_cfg.title);
    let nr_del = nr_ns_win.delegate().expect("nr del");
    let nr_notif = unsafe {
        objc2_foundation::NSNotification::notificationWithName_object(
            objc2_foundation::ns_string!("KytrixNrNotif"),
            Some(&nr_ns_win),
        )
    };
    unsafe {
        let _: () = msg_send![&*nr_del, windowDidChangeScreen: &*nr_notif];
    }
    non_res_win.toggle_maximize();

    let modal_ev = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("modal ev");
    fn noop_win_step(_: &mut MacOsWindow) {}
    app.postEvent_atStart(&modal_ev, false);
    assert!(ev_loop.pump_events_with_modal(
        &mut non_res_win,
        Arc::new(AtomicBool::new(false)),
        &mut |_, _| true,
        &mut noop_win_step,
    ));
    let mut sent_modal_ev = false;
    assert!(ev_loop.pump_events_with_modal_with(
        &mut non_res_win,
        Arc::new(AtomicBool::new(true)),
        &mut |_, _| false,
        &mut noop_win_step,
        &mut |_| {
            if sent_modal_ev {
                None
            } else {
                sent_modal_ev = true;
                Some(Retained::clone(&modal_ev))
            }
        },
        &mut default_modal_observer,
        &mut |_, _, guard| {
            let g = guard.expect("guard");
            unsafe {
                call_modal_observer_raw(g.slot_ptr());
            }
        },
    ));
    drop(non_res_win);

    fn ok_modal_step(_: &mut dyn PlatformHost) -> Result<(), EngineError> {
        Ok(())
    }
    let mut mh = MacOsHost::create(&cfg).expect("mh");
    let _ = mh.window_mut();
    {
        let wh = mh.window_host_mut();
        assert!(wh.uses_macos_chrome());
        assert!(wh.macos_traffic_light_inset() >= MACOS_TRAFFIC_LIGHT_INSET_LEFT);
        let _ = wh.dispatcher();
    }
    assert!(mh.macos_traffic_light_inset() >= MACOS_TRAFFIC_LIGHT_INSET_LEFT);
    assert!(mh.pump_with(&mut |_, _| true));
    assert!(!mh.pump_with(&mut |_, _| false));
    let app_def_1 = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("app def 1");
    app.postEvent_atStart(&app_def_1, false);
    assert!(mh.pump());
    let app_def_2 = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("app def 2");
    app.postEvent_atStart(&app_def_2, false);
    assert!(ev_loop.pump_events(&mut |_| false));
    let app_def_3 = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
        NSEventType::ApplicationDefined,
        NSPoint::new(0.0, 0.0),
        NSEventModifierFlags::empty(),
        0.0,
        0,
        None,
        0,
        0,
        0,
    )
    .expect("app def 3");
    app.postEvent_atStart(&app_def_3, false);
    assert!(ev_loop.pump_events(&mut |_| true));
    let _ = mh.pump_with_modal_step(&mut ok_modal_step);
    mh.window_mut().set_in_modal_loop(true);
    let mut mh_sent_ok = false;
    assert!(
        mh.pump_with_modal_step_with(
            &mut ok_modal_step,
            &mut |_| {
                if mh_sent_ok {
                    None
                } else {
                    mh_sent_ok = true;
                    Some(Retained::clone(&app_def_3))
                }
            },
            &mut default_modal_observer,
            &mut |_, _, guard| {
                let g = guard.expect("guard");
                unsafe {
                    call_modal_observer_raw(g.slot_ptr());
                }
            },
        )
        .is_ok()
    );
    let mut mh_sent_err = false;
    assert!(
        mh.pump_with_modal_step_with(
            &mut |_| Err(EngineError::Platform(PlatformError::Init(
                "modal step err".into()
            ))),
            &mut |_| {
                if mh_sent_err {
                    None
                } else {
                    mh_sent_err = true;
                    Some(Retained::clone(&app_def_3))
                }
            },
            &mut default_modal_observer,
            &mut |_, _, guard| {
                let g = guard.expect("guard");
                unsafe {
                    call_modal_observer_raw(g.slot_ptr());
                    call_modal_observer_raw(g.slot_ptr());
                }
            },
        )
        .is_err()
    );
    mh.window_mut().set_in_modal_loop(false);
    let dl_slot = mh.window().display_link_slot();
    assert!(!dl_slot.is_attached());
    mh.wait_for_next_frame_with_visibility(true, 1.0, &|_| false);
    assert!(!dl_slot.is_attached());
    mh.wait_for_next_frame_with_visibility(true, 1.0, &|_| true);
    assert!(dl_slot.is_attached());
    let dl_ctx = crate::render::metal::device::acquire_shared_context(
        crate::render::capacity::BackendMode::Auto,
    )
    .expect("metal ctx");
    let mut dl_pres = crate::render::metal::presenter::MetalPresenter::new(
        &dl_ctx,
        mh.window().metal_layer(),
        128,
        128,
        2.0,
        Some(Arc::clone(&dl_slot)),
    )
    .expect("dl presenter");
    dl_slot.clear();
    assert!(dl_pres.acquire().is_none());
    mh.wait_for_next_frame_with_visibility(false, 1.0, &|_| false);
    assert!(dl_pres.acquire().is_none());
    drop(dl_pres);
    drop(mh);
    assert!(!dl_slot.is_attached());

    struct EmptyDel;
    impl WindowDelegate for EmptyDel {
        fn mount(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {}
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            false
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            false
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {}
    }
    {
        let mut ed = EmptyDel;
        let mut tmp_rt = ReactiveRuntime::new();
        let w_tmp = app_w.window_mut(wid_w).unwrap();
        let _ = ed.handle_input(w_tmp, &mut tmp_rt, &InputKind::PointerLeave);
        let _ = ed.tick(w_tmp, &mut tmp_rt, 0.0);
        let _ = ed.chrome_regions(w_tmp);
        let _ = ed.current_cursor();
        ed.set_maximized(false);
        let _ = ed.drain_host_commands();
        ed.shutdown();
    }
    fn fail_render_backend(
        _: Retained<CAMetalLayer>,
        _: LogicalSize,
        _: ScaleFactor,
        _: std::sync::Arc<crate::render::metal::presenter::DisplayLinkDrawableSlot>,
    ) -> Result<crate::render::metal::renderer::MetalRenderer, crate::error::RenderError> {
        Err(crate::error::RenderError::NoAdapter)
    }
    assert!(
        run_desktop_with(
            cfg.clone(),
            &mut EmptyDel,
            &mut |_| Err(PlatformError::Init("host err".into())),
            &mut fail_render_backend,
        )
        .is_err()
    );
    assert!(
        run_desktop_with(
            cfg,
            &mut EmptyDel,
            &mut MacOsHost::create,
            &mut fail_render_backend,
        )
        .is_err()
    );
    let _ = EngineError::Render(RenderError::NoAdapter);
    let _ = Appearance::Dark;
    let _ = MacOsA11yAdapter::sync_window;
}

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn bench_metal_warm_binary_archive_init_us(iters: usize) -> f64 {
    use std::time::{Duration, Instant};

    use crate::render::metal::{
        device::acquire_shared_context, pipeline::create_pso_bank_with_cache,
    };

    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");
    let tmp_dir = std::env::temp_dir().join(format!("kytrix-metal-perf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let cache_path = tmp_dir.join("warm_perf.metallib");
    let cold = create_pso_bank_with_cache(&ctx.device, Some(cache_path.clone())).expect("cold");
    cold.wait_all_ready().expect("cold ready");
    let warm_once =
        create_pso_bank_with_cache(&ctx.device, Some(cache_path.clone())).expect("warm1");
    warm_once.wait_all_ready().expect("warm1 ready");

    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let bank = create_pso_bank_with_cache(&ctx.device, Some(cache_path.clone())).expect("warm");
        bank.wait_all_ready().expect("warm ready");
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn bench_metal_first_frame_with_readback_us(iters: usize) -> f64 {
    use std::time::{Duration, Instant};

    use crate::{
        animation::MotionTable,
        render::{metal::renderer::MetalRenderer, types::RendererBackend},
        scene::{DisplayList, EffectQuad},
        text::atlas::GlyphAtlas,
        theme::Theme,
    };

    let mut dl = DisplayList::default();
    dl.reset([256, 256], Theme::dark().palette.canvas);
    dl.generation = 1;
    dl.emit_quad(EffectQuad {
        rect: [16.0, 16.0, 96.0, 64.0],
        radii: [6.0; 4],
        fills: [Color::hex(0x2563EB).to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    let motion = MotionTable::default();
    let mut atlas = GlyphAtlas::new(64, 4);

    let mut warm = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("warm");
    let _ = warm
        .render_first_frame(&dl, &motion, &mut atlas)
        .expect("warm f");
    let _ = warm.readback().expect("warm rb");

    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let mut r = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("r");
        let _ = r.render_first_frame(&dl, &motion, &mut atlas).expect("f1");
        let img = r.readback().expect("rb");
        std::hint::black_box(img.width);
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn measure_metal_static_backdrop_kawase_passes() -> u64 {
    use crate::{
        animation::MotionTable,
        render::{metal::renderer::MetalRenderer, types::RendererBackend},
        scene::{BackdropBlurItem, DisplayList, EffectQuad},
        text::atlas::GlyphAtlas,
        theme::Theme,
    };

    let mut r = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("bd r");
    let mut dl1 = DisplayList::default();
    dl1.reset([256, 256], Theme::dark().palette.canvas);
    dl1.generation = 1;
    dl1.emit_quad(EffectQuad {
        rect: [0.0, 0.0, 256.0, 256.0],
        radii: [0.0; 4],
        fills: [Color::hex(0x1E293B).to_premul_linear(), [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    });
    dl1.emit_backdrop_blur(BackdropBlurItem {
        rect: [16.0, 16.0, 96.0, 64.0],
        radii: [6.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    let motion = MotionTable::default();
    let mut atlas = GlyphAtlas::new(64, 4);
    let _ = r
        .render_frame(&dl1, &motion, &mut atlas)
        .expect("bd frame 1");
    let single_passes = r.kawase_pass_count();

    let mut dl2 = dl1.clone();
    dl2.generation = 2;
    dl2.emit_backdrop_blur(BackdropBlurItem {
        rect: [140.0, 16.0, 96.0, 64.0],
        radii: [6.0; 4],
        blur_px: 8.0,
        clip_id: 0,
        motion_id: 0,
        pad: 0,
    });
    let _ = r
        .render_frame(&dl2, &motion, &mut atlas)
        .expect("bd frame 2");
    let two_passes = r.kawase_pass_count() - single_passes;
    assert!(single_passes >= 2);
    two_passes.saturating_sub(single_passes)
}

#[cfg(target_os = "macos")]
#[doc(hidden)]
pub fn bench_mac_fonts_targeted_load_us(iters: usize) -> f64 {
    use std::time::{Duration, Instant};

    use crate::text::mac_fonts::{
        build_targeted_font_context_from_paths, resolve_core_font_paths_for,
    };

    let families = [
        ".AppleSystemUIFont",
        "SF Pro Text",
        "Helvetica Neue",
        "PingFang SC",
        "Menlo",
        "Apple Color Emoji",
    ];
    let warm_paths = resolve_core_font_paths_for(&families);
    let _ = build_targeted_font_context_from_paths(&warm_paths);

    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let paths = resolve_core_font_paths_for(&families);
        let ctx = build_targeted_font_context_from_paths(&paths);
        std::hint::black_box(ctx.is_some());
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

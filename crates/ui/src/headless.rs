use std::{ops::Range, path::Path};

use accesskit::{ActionRequest, Role, Toggled, TreeUpdate};
use ahash::AHashMap;
use smallvec::SmallVec;
use smol_str::SmolStr;

#[cfg(target_os = "windows")]
use crate::render::d3d12::renderer::D3d12Renderer as HeadlessRenderer;
#[cfg(not(target_os = "windows"))]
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
    pub fn readback(&mut self, id: WindowId) -> Result<RgbaImage, RenderError> {
        self.renderers
            .get_mut(&id)
            .ok_or_else(|| RenderError::Readback("unknown headless window".into()))?
            .readback()
    }
}

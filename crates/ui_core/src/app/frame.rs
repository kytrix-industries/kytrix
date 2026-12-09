use ahash::AHashMap;
use taffy::AvailableSpace;

use crate::{
    a11y::A11yProjector,
    animation::{AnimationTimeline, MotionTable},
    app::{hud::DebugHud, pacer::FramePacer},
    chart::ChartStore,
    color::Color,
    event::{InputKind, KeyCode, KeyState, Modifiers},
    interaction::{DispatchOutcome, InteractionEngine},
    layout::{LayoutReport, LayoutStore, LeafMeasurer},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    render::{RenderStats, RendererBackend},
    resources::ImageStore,
    scene::{DisplayList, PaintContext, paint_scene},
    style::cascade::resolve_dirty_subtrees,
    text::{GlyphAtlas, RasterMode, TextEditor, TextShaper, TextStore, TextStyle},
    tree::{
        DomTree, NodeId, NodeKind, WindowId, dirty::DirtyFlags, hitbox::HitboxList,
        scroll::ScrollStore,
    },
};

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameOutcome {
    pub frame_index: u64,
    pub did_cascade: bool,
    pub did_layout: bool,
    pub did_paint: bool,
    pub did_render: bool,
    pub motion_only_update: bool,
    pub idle: bool,
    pub layout_report: LayoutReport,
    pub render_stats: RenderStats,
}

pub struct Window {
    pub id: WindowId,
    pub title: String,
    pub tree: DomTree,
    pub layout: LayoutStore,
    pub scroll: ScrollStore,
    pub texts: TextStore,
    pub charts: ChartStore,
    pub images: ImageStore,
    pub editors: AHashMap<NodeId, TextEditor>,
    pub timeline: AnimationTimeline,
    pub motion: MotionTable,
    pub interaction: InteractionEngine,
    pub a11y: A11yProjector,
    pub display_list: DisplayList,
    pub hitboxes: HitboxList,
    pub pacer: FramePacer,
    pub hud: DebugHud,
    pub viewport: LogicalSize,
    pub scale: ScaleFactor,
    pub clear_color: Color,
    pub raster_mode: RasterMode,
    pub last_render_stats: RenderStats,
    pub frame_index: u64,
    scene_dirty: bool,
    has_ever_painted: bool,
}

impl Window {
    pub fn new(
        id: WindowId,
        title: impl Into<String>,
        viewport: LogicalSize,
        scale: ScaleFactor,
    ) -> Self {
        let title_str = title.into();
        let mut a11y = A11yProjector::new(title_str.clone());
        a11y.set_window_title(title_str.clone());
        Self {
            id,
            title: title_str,
            tree: DomTree::new(id),
            layout: LayoutStore::new(),
            scroll: ScrollStore::new(),
            texts: TextStore::new(),
            charts: ChartStore::new(),
            images: ImageStore::new(),
            editors: AHashMap::new(),
            timeline: AnimationTimeline::new(),
            motion: MotionTable::new(),
            interaction: InteractionEngine::new(),
            a11y,
            display_list: DisplayList::new(),
            hitboxes: HitboxList::new(),
            pacer: FramePacer::new(60.0),
            hud: DebugHud::new(false),
            viewport,
            scale,
            clear_color: Color::hex(0x0B0F17),
            raster_mode: RasterMode::Grayscale,
            last_render_stats: RenderStats::default(),
            frame_index: 0,
            scene_dirty: true,
            has_ever_painted: false,
        }
    }

    pub fn viewport_px(&self) -> [u32; 2] {
        let dpr = self.scale.value().max(1.0);
        [
            (self.viewport.width.value() * dpr).round().max(1.0) as u32,
            (self.viewport.height.value() * dpr).round().max(1.0) as u32,
        ]
    }

    pub fn mark_scene_dirty(&mut self) {
        self.scene_dirty = true;
        self.pacer.request_redraw();
    }

    pub fn resize(&mut self, viewport: LogicalSize, scale: ScaleFactor) {
        if self.viewport == viewport && self.scale == scale {
            return;
        }
        self.viewport = viewport;
        self.scale = scale;
        let root = self.tree.root();
        self.tree
            .mark_dirty(root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        self.mark_scene_dirty();
    }

    pub fn remove_node(&mut self, node: NodeId) {
        self.interaction.on_node_removed(&self.tree, node);
        if let Ok(removed) = self.tree.remove_subtree(node) {
            for n in removed.nodes {
                self.timeline.cancel_node(n);
                self.layout.remove_node(n);
                self.texts.remove(n);
                self.charts.remove(n);
                self.images.remove(n);
                self.editors.remove(&n);
                self.scroll.remove_node(n);
            }
        }
        self.mark_scene_dirty();
    }

    pub fn handle_input(&mut self, input: &InputKind) -> DispatchOutcome {
        let mut editor_changed = false;
        if let InputKind::Key {
            code,
            state: KeyState::Down,
            modifiers,
            text,
            ..
        } = input
            && let Some(focused) = self.interaction.focus.focused()
            && let Some(editor) = self.editors.get_mut(&focused)
        {
            let ts_ms = (self.timeline.now_s() * 1000.0) as u64;
            let shift = modifiers.contains(Modifiers::SHIFT);
            let word = modifiers.contains(Modifiers::CTRL);
            let cmd = modifiers.primary_command();
            let mutated = match code {
                KeyCode::Backspace => editor.backspace(word, ts_ms),
                KeyCode::Delete => editor.delete_forward(word, ts_ms),
                KeyCode::ArrowLeft => {
                    editor.move_left(word, shift);
                    true
                }
                KeyCode::ArrowRight => {
                    editor.move_right(word, shift);
                    true
                }
                KeyCode::Home => {
                    editor.move_home(shift);
                    true
                }
                KeyCode::End => {
                    editor.move_end(shift);
                    true
                }
                KeyCode::KeyA if cmd => {
                    editor.select_all();
                    true
                }
                KeyCode::KeyZ if cmd && shift => editor.redo(),
                KeyCode::KeyZ if cmd => editor.undo(),
                KeyCode::KeyY if cmd => editor.redo(),
                _ => {
                    if !cmd
                        && !modifiers.contains(Modifiers::ALT)
                        && let Some(t) = text.as_ref()
                        && !t.is_empty()
                        && !t.chars().all(|c| c.is_control())
                    {
                        editor.insert_text(t.as_str(), ts_ms)
                    } else {
                        false
                    }
                }
            };
            if mutated {
                let (display, spans) = editor.display_text_and_spans();
                let mut content = self.texts.get(focused).cloned().unwrap_or_default();
                content.text = display.into();
                content.spans = spans;
                content.version = content.version.wrapping_add(1);
                self.texts.set(focused, content);
                self.tree
                    .mark_dirty(focused, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                self.mark_scene_dirty();
                editor_changed = true;
            }
        }
        let mut outcome =
            self.interaction
                .dispatch_input(&self.tree, &self.hitboxes, &mut self.scroll, input);
        if editor_changed {
            outcome.handled = true;
        }
        if outcome.scroll_changed
            || outcome.focus_changed
            || outcome.hovered_changed
            || outcome.handled
        {
            self.mark_scene_dirty();
        }
        if let InputKind::Ime(ime) = input
            && let Some(focused) = self.interaction.focus.focused()
            && let Some(editor) = self.editors.get_mut(&focused)
        {
            let ts_ms = (self.timeline.now_s() * 1000.0) as u64;
            if editor.handle_ime(ime.clone(), ts_ms) {
                let (display, spans) = editor.display_text_and_spans();
                let mut content = self.texts.get(focused).cloned().unwrap_or_default();
                content.text = display.into();
                content.spans = spans;
                content.version = content.version.wrapping_add(1);
                self.texts.set(focused, content);
                self.tree
                    .mark_dirty(focused, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                self.mark_scene_dirty();
            }
        }
        outcome
    }

    pub fn text_byte_index_at(
        &self,
        node: NodeId,
        world_point: LogicalPoint,
        shaper: &mut TextShaper,
    ) -> Option<usize> {
        let content = self.texts.get(node)?;
        let geom = self.tree.geometry(node)?;
        let style = content.style_override.clone().unwrap_or_else(|| {
            self.tree
                .inherited_style(node)
                .map(|s| TextStyle::from_inherited(s.as_ref()))
                .unwrap_or_default()
        });
        let max_w = (geom.world_rect.size.width.value() > 0.0)
            .then_some(geom.world_rect.size.width.value());
        let shaped = shaper.shape(&content.text, &content.spans, &style, max_w);
        let local = LogicalPoint::new(
            px(world_point.x.value() - geom.world_rect.origin.x.value()),
            px(world_point.y.value() - geom.world_rect.origin.y.value()),
        );
        Some(shaped.hit_test(local).byte_index)
    }

    pub fn needs_work(&self) -> bool {
        let tree_dirty = self.tree.dirty.paint_dirty
            || self.tree.dirty.layout_dirty
            || !self.tree.dirty.style_cascade.is_empty();
        self.scene_dirty
            || !self.has_ever_painted
            || tree_dirty
            || self.timeline.has_active()
            || self.scroll.has_active_inertia()
            || self.pacer.needs_redraw(self.timeline.has_active())
    }

    pub fn step_frame(
        &mut self,
        now_s: f64,
        dt_s: f64,
        shaper: &mut TextShaper,
        atlas: &mut GlyphAtlas,
        renderer: &mut dyn RendererBackend,
    ) -> Result<FrameOutcome, crate::error::RenderError> {
        self.interaction.set_clock(now_s);
        let anim_updated = self.timeline.advance(now_s);
        let inertia_moved = self.scroll.step_inertia(dt_s as f32);
        if !inertia_moved.is_empty() {
            self.scene_dirty = true;
        }
        let tree_dirty = self.tree.dirty.paint_dirty
            || self.tree.dirty.layout_dirty
            || !self.tree.dirty.style_cascade.is_empty();
        let structural_dirty = self.scene_dirty || !self.has_ever_painted || tree_dirty;

        if !structural_dirty && anim_updated == 0 {
            self.pacer.record_idle();
            return Ok(FrameOutcome {
                frame_index: self.frame_index,
                idle: true,
                ..Default::default()
            });
        }

        self.frame_index += 1;
        shaper.begin_frame();
        atlas.begin_frame(self.frame_index, renderer.completed_fence());

        if !structural_dirty && anim_updated > 0 && self.has_ever_painted {
            let motion_changed = self.motion.refresh_from_timeline(&self.timeline);
            if motion_changed {
                let stats = renderer.render_frame(&self.display_list, &self.motion, atlas)?;
                self.last_render_stats = stats;
                self.pacer
                    .record_rendered(now_s, stats.frame_time_us as f64 / 1000.0);
                return Ok(FrameOutcome {
                    frame_index: self.frame_index,
                    did_render: true,
                    motion_only_update: true,
                    render_stats: stats,
                    ..Default::default()
                });
            }
        }

        let did_cascade = !self.tree.dirty.style_cascade.is_empty();
        if did_cascade {
            resolve_dirty_subtrees(&mut self.tree);
        }

        let did_layout = self.tree.dirty.layout_dirty || !self.has_ever_painted;
        let layout_report = if did_layout {
            let mut text_sizes = collect_text_measure_cache(&self.tree, &self.texts, shaper);
            let mut cached_measurer = CachedTextMeasurer {
                sizes: &mut text_sizes,
                images: &self.images,
            };
            self.layout.compute(
                &mut self.tree,
                &mut self.scroll,
                self.viewport,
                self.scale,
                &mut cached_measurer,
            )
        } else {
            LayoutReport::default()
        };

        self.apply_popup_placements();

        let vp_px = self.viewport_px();
        let fence = renderer.completed_fence();
        {
            let mut paint_ctx = PaintContext {
                tree: &self.tree,
                scroll: &self.scroll,
                texts: &self.texts,
                charts: &self.charts,
                images: &self.images,
                shaper,
                atlas,
                timeline: &self.timeline,
                motion: &mut self.motion,
                scale: self.scale,
                viewport_px: vp_px,
                clear_color: self.clear_color,
                gpu_fence: fence,
                raster_mode: self.raster_mode,
            };
            paint_scene(&mut paint_ctx, &mut self.display_list, &mut self.hitboxes);
        }

        self.hud.emit_overlay(
            &mut self.display_list,
            shaper,
            atlas,
            self.scale,
            self.pacer.stats(),
            self.last_render_stats,
            fence,
        );

        let stats = renderer.render_frame(&self.display_list, &self.motion, atlas)?;
        self.last_render_stats = stats;
        self.pacer
            .record_rendered(now_s, stats.frame_time_us as f64 / 1000.0);
        self.tree.dirty.clear_all();
        self.scene_dirty = false;
        self.has_ever_painted = true;

        Ok(FrameOutcome {
            frame_index: self.frame_index,
            did_cascade,
            did_layout,
            did_paint: true,
            did_render: true,
            motion_only_update: false,
            idle: false,
            layout_report,
            render_stats: stats,
        })
    }

    fn apply_popup_placements(&mut self) {
        let updates: Vec<(NodeId, crate::math::LogicalPoint)> = self
            .interaction
            .popups
            .entries()
            .iter()
            .filter_map(|p| {
                let placement = p.placement?;
                let geom = self.tree.geometry(p.root)?;
                let origin = placement.compute_origin(geom.local_rect.size, self.viewport);
                Some((p.root, origin))
            })
            .collect();
        for (node, origin) in updates {
            if let Some(mut geom) = self.tree.geometry(node) {
                let dx = origin.x.value() - geom.world_rect.origin.x.value();
                let dy = origin.y.value() - geom.world_rect.origin.y.value();
                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                    geom.world_rect.origin = origin;
                    self.tree.set_geometry(node, geom);
                    offset_descendants(&mut self.tree, node, dx, dy);
                }
            }
        }
    }
}

fn offset_descendants(tree: &mut DomTree, root: NodeId, dx: f32, dy: f32) {
    let mut stack = Vec::new();
    let mut c = tree.first_child(root);
    while let Some(child) = c {
        stack.push(child);
        c = tree.next_sibling(child);
    }
    while let Some(node) = stack.pop() {
        if let Some(mut g) = tree.geometry(node) {
            g.world_rect.origin.x = px(g.world_rect.origin.x.value() + dx);
            g.world_rect.origin.y = px(g.world_rect.origin.y.value() + dy);
            tree.set_geometry(node, g);
        }
        let mut ch = tree.first_child(node);
        while let Some(child) = ch {
            stack.push(child);
            ch = tree.next_sibling(child);
        }
    }
}

struct TextMeasureRecord {
    text: smol_str::SmolStr,
    spans: Vec<crate::text::TextSpan>,
    style: TextStyle,
    unwrapped_size: LogicalSize,
}

fn collect_text_measure_cache<'a>(
    tree: &DomTree,
    texts: &TextStore,
    shaper: &'a mut TextShaper,
) -> (AHashMap<NodeId, TextMeasureRecord>, &'a mut TextShaper) {
    let mut map = AHashMap::new();
    let mut stack = vec![tree.root()];
    while let Some(node) = stack.pop() {
        if let Some(NodeKind::Text(_)) = tree.kind(node)
            && let Some(content) = texts.get(node)
        {
            let style = content.style_override.clone().unwrap_or_else(|| {
                tree.inherited_style(node)
                    .map(|s| TextStyle::from_inherited(s.as_ref()))
                    .unwrap_or_default()
            });
            let shaped = shaper.shape(&content.text, &content.spans, &style, None);
            map.insert(
                node,
                TextMeasureRecord {
                    text: content.text.clone(),
                    spans: content.spans.clone(),
                    style,
                    unwrapped_size: LogicalSize::new(px(shaped.width), px(shaped.height)),
                },
            );
        }
        let mut c = tree.first_child(node);
        while let Some(child) = c {
            stack.push(child);
            c = tree.next_sibling(child);
        }
    }
    (map, shaper)
}

struct CachedTextMeasurer<'a> {
    sizes: &'a mut (AHashMap<NodeId, TextMeasureRecord>, &'a mut TextShaper),
    images: &'a ImageStore,
}

impl LeafMeasurer for CachedTextMeasurer<'_> {
    fn measure_text(
        &mut self,
        node: NodeId,
        _text_id: crate::tree::TextNodeId,
        known: taffy::Size<Option<f32>>,
        available: taffy::Size<AvailableSpace>,
    ) -> LogicalSize {
        let Some(rec) = self.sizes.0.get(&node) else {
            return LogicalSize::ZERO;
        };
        let max_w = known.width.or(match available.width {
            AvailableSpace::Definite(w) => Some(w),
            AvailableSpace::MinContent => Some(0.0),
            AvailableSpace::MaxContent => None,
        });
        if max_w.is_none() || max_w.is_some_and(|w| w >= rec.unwrapped_size.width.value()) {
            return LogicalSize::new(
                px(known.width.unwrap_or(rec.unwrapped_size.width.value())),
                px(known.height.unwrap_or(rec.unwrapped_size.height.value())),
            );
        }
        let shaped = self.sizes.1.shape(&rec.text, &rec.spans, &rec.style, max_w);
        LogicalSize::new(
            px(known.width.unwrap_or(shaped.width)),
            px(known.height.unwrap_or(shaped.height)),
        )
    }

    fn measure_image(
        &mut self,
        node: NodeId,
        _image_id: crate::tree::ImageNodeId,
        known: taffy::Size<Option<f32>>,
        _available: taffy::Size<AvailableSpace>,
    ) -> LogicalSize {
        let intrinsic = self
            .images
            .get(node)
            .map(|c| (c.image.width as f32, c.image.height as f32))
            .unwrap_or((0.0, 0.0));
        match (known.width, known.height) {
            (Some(w), Some(h)) => LogicalSize::new(px(w), px(h)),
            (Some(w), None) => {
                let h = if intrinsic.0 > 0.0 {
                    w * (intrinsic.1 / intrinsic.0)
                } else {
                    0.0
                };
                LogicalSize::new(px(w), px(h))
            }
            (None, Some(h)) => {
                let w = if intrinsic.1 > 0.0 {
                    h * (intrinsic.0 / intrinsic.1)
                } else {
                    0.0
                };
                LogicalSize::new(px(w), px(h))
            }
            (None, None) => LogicalSize::new(px(intrinsic.0), px(intrinsic.1)),
        }
    }
}

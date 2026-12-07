use std::{rc::Rc, sync::Arc};

use smallvec::SmallVec;

#[cfg(feature = "test-support")]
use crate::test_support::record::{ChunkOutcome, ChunkPaintEntry, PaintLog};
use crate::{
    error::EngineError,
    focus::visible::FocusPaint,
    math::{
        DevicePixelRatio, DeviceRect, LogicalPoint, LogicalPx, LogicalRect, PhysicalPx, Vec2, dp,
        physical_px, px,
    },
    node::{
        id::{NodeId, NodeSlot},
        image::{ImageContent, ImageFit, cover_tile, fit_bounds, variant_target},
        tree::{
            BakedGeometryChunk, NodeKind, NodeTree, PaintTraits, PopupTransform, ScrollLayerMode,
        },
    },
    paint::{
        color::Color,
        extent::PaintedExtent,
        primitive::{
            CanvasDraw, GeometryDraw, GlyphQuad, GlyphRun, Gradient, Image, PositionedGlyph,
            Primitive, Quad, QuadPaint, Shadow,
        },
        scene::{ChainId, ChunkId},
        style::{PaintSpec, StylePatch},
    },
    render::{
        chain::{
            ChainOwn, Channel, ClipId, ClipNode, EffectId, EffectNode, MAX_CLIP_DEPTH, TransformId,
        },
        damage::{DamageAccumulator, DamageSummary},
        layer::{
            LayerContent, LayerOp, LayerTarget, layer_clips, nearest_layer_of_chain,
            rebase_translate,
        },
    },
    resources::ResourceCache,
    text::{InlineBoxPaint, ShapedLine, ShapedTextItem},
};

pub(crate) struct PaintPass<'a> {
    pub tree: &'a mut NodeTree,
    pub geometry: &'a crate::paint::geometry_store::GeometryStore,
    pub damage: &'a mut DamageAccumulator,
    pub scale: DevicePixelRatio,
    pub frame: DeviceRect,
    pub removed_chunks: &'a mut Vec<ChunkId>,
    pub focus: FocusPaint,
    pub atlases: Option<crate::window::canvas_text::GlyphAtlases>,
    pub resources: Option<&'a ResourceCache>,
    pub canvas_text: &'a ahash::HashMap<NodeId, crate::window::canvas_text::ResolvedCanvasText>,
    pub scroll_slots: &'a mut Vec<crate::render::delta::ScrollSlotPaint>,
    pub scroll_slot_nodes: &'a mut Vec<NodeId>,
    pub effect_work: &'a [NodeId],
    #[cfg(feature = "test-support")]
    pub log: PaintLog,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaintMode {
    Full,
    Incremental,
}

impl PaintMode {
    const fn is_full(self) -> bool {
        matches!(self, Self::Full)
    }
}

pub(crate) struct PaintReport {
    pub rebuilt: usize,
    pub damage: DamageSummary,
    pub order_rebuilt: bool,
    pub stale_text: SmallVec<[NodeId; 4]>,
    pub unresolved_canvas_text: usize,
    pub skipped_inline_images: SmallVec<[u64; 4]>,
    #[cfg(feature = "test-support")]
    pub log: PaintLog,
}

impl PaintPass<'_> {
    pub(crate) fn run(&mut self) -> Result<PaintReport, EngineError> {
        self.execute(PaintMode::Full, &[])
    }

    pub(crate) fn run_incremental(&mut self, dirty: &[NodeId]) -> Result<PaintReport, EngineError> {
        self.execute(PaintMode::Incremental, dirty)
    }

    fn execute(&mut self, mode: PaintMode, dirty: &[NodeId]) -> Result<PaintReport, EngineError> {
        let tree = &mut *self.tree;
        let focus_host = self
            .focus
            .target
            .and_then(|target| crate::focus::visible::ring_host(tree, target));
        let removed_chunks = &mut *self.removed_chunks;
        let damage = &mut *self.damage;
        let mut order: Vec<ChunkId> = Vec::new();
        let scroll_slots = &mut *self.scroll_slots;
        let scroll_slot_nodes = &mut *self.scroll_slot_nodes;
        let scale = self.scale;
        let frame = self.frame;
        #[cfg(feature = "test-support")]
        let log = std::mem::take(&mut self.log);
        if mode.is_full() {
            tree.begin_full_scroll_slots();
            scroll_slots.clear();
            scroll_slots.push(crate::render::delta::ScrollSlotPaint::sentinel());
            scroll_slot_nodes.clear();
        }
        let mut context = PaintContext {
            geometry: self.geometry,
            tree,
            damage,
            scale,
            mode,
            order: &mut order,
            scroll_slots,
            scroll_slot_nodes,
            focus: self.focus,
            focus_host,
            atlases: self.atlases,
            resources: self.resources,
            canvas_text: self.canvas_text,
            stale_text: SmallVec::new(),
            unresolved_canvas_text: 0,
            skipped_inline_images: SmallVec::new(),
            #[cfg(feature = "test-support")]
            log,
            rebuilt: 0,
            visited: 0,
            emitted: 0,
            chunks_created: 0,
            chunks_cleared: 0,
            released_chunks: SmallVec::new(),
            removed_chunks: SmallVec::new(),
            chunk_scratch: Vec::new(),
            baked_scratch: SmallVec::new(),
            rebuild_scratch: SmallVec::new(),
            group_stack: Vec::new(),
            layer_records: Vec::new(),
            scroll_tile_used: SmallVec::new(),
            effect_cache: None,
            upgrading: false,
        };
        let effect_work = self.effect_work;
        let effect_updates = apply_effect_updates(&mut context, effect_work);
        let created_before_upgrades = context.chunks_created;
        if mode.is_full() {
            let _ = context.tree.take_layer_upgrades();
            context.tree.begin_full_paint();
            let mut clip = ClipContext::default();
            let root = context.tree.root_slot();
            paint_node(
                &mut context,
                root,
                false,
                &mut clip,
                NodePaintInput {
                    total: LogicalPoint::ZERO,
                    slot_offset: LogicalPoint::ZERO,
                    slot: 0,
                    inherited_opacity: 1.0,
                    inherited_scale: None,
                    chain: ChainId::NONE,
                    in_layer: false,
                },
            )?;
        } else {
            context.tree.begin_order_frame();
            let upgrades = context.tree.take_layer_upgrades();
            for root in upgrades.iter().copied() {
                let mut ancestor = ancestor_paint_ctx(&mut context, root);
                context.upgrading = true;
                let painted = paint_node(
                    &mut context,
                    root.into(),
                    ancestor.hidden,
                    &mut ancestor.clip,
                    ancestor.input,
                );
                context.upgrading = false;
                if let Some(chain) = ancestor.owned_chain.take() {
                    context.tree.chains_mut().release_chain(chain);
                }
                painted?;
            }
            paint_dirty(&mut context, dirty, &upgrades)?;
        }
        if context.mode.is_full() {
            let used = std::mem::take(&mut context.scroll_tile_used);
            for node in context.tree.scroll_tile_nodes() {
                if used.contains(&node) {
                    continue;
                }
                for chain in context.tree.take_scroll_tile_chains(node) {
                    context.tree.chains_mut().release_chain(chain);
                }
            }
        }
        let created_in_upgrades = context.chunks_created - created_before_upgrades;
        let mut order_splices = context.tree.take_order_splices();
        let order_rebuilt = match context.mode {
            PaintMode::Full => {
                let fallback = context.tree.take_order_fallback();
                if fallback {
                    let order = context.tree.rebuild_render_order();
                    context.tree.set_order(&order);
                    context.tree.note_order_rebuild();
                    order_splices = 0;
                    true
                } else {
                    context.tree.set_order(context.order);
                    false
                }
            }
            PaintMode::Incremental => {
                perf_guard!(Order);
                let fallback = context.tree.take_order_fallback();
                if fallback {
                    let order = context.tree.rebuild_render_order();
                    context.tree.set_order(&order);
                    context.tree.note_order_rebuild();
                    order_splices = 0;
                    true
                } else {
                    order_splices > 0
                }
            }
        };
        context.tree.chains_mut().rebuild_palettes(scale);
        if !context.mode.is_full() && context.tree.has_cache_groups() {
            let mut cache_dirty: Vec<NodeId> =
                Vec::with_capacity(dirty.len().saturating_add(effect_work.len()));
            cache_dirty.extend_from_slice(dirty);
            cache_dirty.extend_from_slice(effect_work);
            context.tree.invalidate_cache_groups(&cache_dirty);
        }
        if context.mode.is_full() {
            let order = std::mem::take(context.order);
            let layers = build_layer_ops(&mut context, &order);
            *context.order = order;
            context.tree.layers_mut().replace(layers);
        } else if !context.layer_records.is_empty() {
            let created_outside =
                context.chunks_created - created_before_upgrades - created_in_upgrades;
            if created_outside > 0 || !context.released_chunks.is_empty() {
                context.tree.force_full_paint();
            }
            let dirty_chunks = painted_chunks(context.tree, dirty);
            let (layers, chains, chunks) = context.tree.layer_parts();
            layers.refresh(chains, chunks, &dirty_chunks);
            let order: Vec<ChunkId> = context.tree.chunks.order().to_vec();
            let upgraded = build_layer_ops(&mut context, &order);
            context.tree.layers_mut().merge(upgraded);
        } else if context.chunks_created > 0 || !context.released_chunks.is_empty() {
            context.tree.layers_mut().invalidate();
        } else if !context.tree.layers_mut().is_empty() {
            let dirty_chunks = painted_chunks(context.tree, dirty);
            let (layers, chains, chunks) = context.tree.layer_parts();
            layers.refresh(chains, chunks, &dirty_chunks);
        }
        context.tree.end_order_frame();
        removed_chunks.extend(context.removed_chunks.iter().copied());
        context.tree.note_order_splice_roots(order_splices);
        let damage = context.damage.finish(frame);
        let visited = context.visited;
        #[cfg(feature = "perf-probe")]
        let emitted = context.emitted;
        context
            .tree
            .note_paint_frame(context.mode.is_full(), visited);
        #[cfg(feature = "perf-probe")]
        crate::perf::note_paint_counts(visited, emitted);
        let effect_repaints = context.tree.take_effect_repaints();
        let cache_invalidations = context.tree.take_cache_invalidations();
        #[cfg(feature = "perf-probe")]
        crate::perf::note_cache_invalidations(cache_invalidations);
        #[cfg(feature = "perf-probe")]
        crate::perf::note_effect_work(effect_updates, effect_repaints);
        #[cfg(not(feature = "perf-probe"))]
        let _ = (effect_updates, effect_repaints, cache_invalidations);
        #[cfg(feature = "perf-probe")]
        crate::perf::note_order_work(
            order_splices,
            context.chunks_created,
            context.released_chunks.len(),
            order_rebuilt,
        );
        #[cfg(feature = "perf-probe")]
        crate::perf::note_paint_chunks(context.chunks_created, context.chunks_cleared);
        #[cfg(feature = "perf-probe")]
        crate::perf::note_text_stale(context.stale_text.len());
        Ok(PaintReport {
            rebuilt: context.rebuilt,
            damage,
            order_rebuilt,
            stale_text: context.stale_text,
            unresolved_canvas_text: context.unresolved_canvas_text,
            skipped_inline_images: context.skipped_inline_images,
            #[cfg(feature = "test-support")]
            log: context.log,
        })
    }
}

struct PaintContext<'a> {
    geometry: &'a crate::paint::geometry_store::GeometryStore,
    tree: &'a mut NodeTree,
    damage: &'a mut DamageAccumulator,
    scale: DevicePixelRatio,
    mode: PaintMode,
    order: &'a mut Vec<ChunkId>,
    scroll_slots: &'a mut Vec<crate::render::delta::ScrollSlotPaint>,
    scroll_slot_nodes: &'a mut Vec<NodeId>,
    focus: FocusPaint,
    focus_host: Option<NodeId>,
    atlases: Option<crate::window::canvas_text::GlyphAtlases>,
    canvas_text: &'a ahash::HashMap<NodeId, crate::window::canvas_text::ResolvedCanvasText>,
    stale_text: SmallVec<[NodeId; 4]>,
    unresolved_canvas_text: usize,
    skipped_inline_images: SmallVec<[u64; 4]>,
    resources: Option<&'a ResourceCache>,
    #[cfg(feature = "test-support")]
    log: PaintLog,
    rebuilt: usize,
    visited: usize,
    emitted: usize,
    chunks_created: usize,
    chunks_cleared: usize,
    released_chunks: SmallVec<[ChunkId; 8]>,
    removed_chunks: SmallVec<[ChunkId; 8]>,
    chunk_scratch: Vec<Primitive>,
    baked_scratch: SmallVec<[crate::node::tree::BakedGeometryChunk; 2]>,
    rebuild_scratch: SmallVec<[bool; 8]>,
    group_stack: Vec<GroupFrame>,
    layer_records: Vec<LayerRecord>,
    scroll_tile_used: SmallVec<[NodeId; 8]>,
    effect_cache: Option<(EffectId, crate::render::chain::EffectAlpha, bool)>,
    upgrading: bool,
}

fn offset_between(total: LogicalPoint, slot_offset: LogicalPoint) -> LogicalPoint {
    LogicalPoint::new(total.x - slot_offset.x, total.y - slot_offset.y)
}

fn chunk_is_quad_image(primitives: &[Primitive]) -> bool {
    primitives
        .iter()
        .all(|primitive| matches!(primitive, Primitive::Quad(_) | Primitive::Image(_)))
}

fn shift_primitive(primitive: &mut Primitive, delta: LogicalPoint) {
    match primitive {
        Primitive::Quad(quad) => quad.bounds = quad.bounds.translate(delta),
        Primitive::Image(image) => image.bounds = image.bounds.translate(delta),
        Primitive::Shadow(shadow) => shadow.rect = shadow.rect.translate(delta),
        Primitive::Path(path) => path.bounds = path.bounds.translate(delta),
        Primitive::Text(_) => {}
        Primitive::GlyphRun(run) => {
            for glyph in &mut run.glyphs {
                glyph.position += delta;
            }
        }
        Primitive::Canvas(draw) => {
            draw.offset += delta;
        }
        Primitive::Geometry(draw) => {
            draw.transform = draw
                .transform
                .then(crate::math::Transform::translate(delta.x, delta.y));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PopupScale {
    factor: f32,
    pivot: LogicalPoint,
}

impl PopupScale {
    fn then(self, inner: Self) -> Self {
        let factor = self.factor * inner.factor;
        if (1.0 - factor).abs() <= f32::EPSILON {
            return self;
        }
        let residual = self.pivot.x.value() * (1.0 - self.factor)
            + inner.pivot.x.value() * self.factor * (1.0 - inner.factor);
        let residual_y = self.pivot.y.value() * (1.0 - self.factor)
            + inner.pivot.y.value() * self.factor * (1.0 - inner.factor);
        Self {
            factor,
            pivot: LogicalPoint::new(
                px(residual / (1.0 - factor)),
                px(residual_y / (1.0 - factor)),
            ),
        }
    }

    fn point(self, point: LogicalPoint) -> LogicalPoint {
        LogicalPoint::new(
            px(self.pivot.x.value() + self.factor * (point.x - self.pivot.x).value()),
            px(self.pivot.y.value() + self.factor * (point.y - self.pivot.y).value()),
        )
    }

    fn length(self, length: LogicalPx) -> LogicalPx {
        px(length.value() * self.factor)
    }

    fn size(self, size: crate::math::LogicalSize) -> crate::math::LogicalSize {
        crate::math::LogicalSize::new(self.length(size.width), self.length(size.height))
    }

    fn rect(self, rect: LogicalRect) -> LogicalRect {
        let origin = self.point(rect.origin);
        LogicalRect::new(
            origin.x,
            origin.y,
            self.length(rect.size.width),
            self.length(rect.size.height),
        )
    }

    fn transform(self) -> crate::math::Transform {
        crate::math::Transform::translate(-self.pivot.x, -self.pivot.y)
            .then(crate::math::Transform::scale(self.factor, self.factor))
            .then(crate::math::Transform::translate(
                self.pivot.x,
                self.pivot.y,
            ))
    }

    fn primitive(self, primitive: Primitive) -> Primitive {
        match primitive {
            Primitive::Quad(mut quad) => {
                quad.bounds = self.rect(quad.bounds);
                quad.corner_radius = quad.corner_radius.map(|radius| self.length(radius));
                quad.paint = match quad.paint {
                    QuadPaint::Solid { fill, border } => QuadPaint::Solid {
                        fill,
                        border: border.map(|border| crate::paint::primitive::Border {
                            width: self.length(border.width),
                            color: border.color,
                        }),
                    },
                    QuadPaint::Gradient(gradient) => QuadPaint::Gradient(gradient),
                };
                Primitive::Quad(quad)
            }
            Primitive::Shadow(mut shadow) => {
                shadow.rect = self.rect(shadow.rect);
                shadow.offset =
                    LogicalPoint::new(self.length(shadow.offset.x), self.length(shadow.offset.y));
                shadow.blur = self.length(shadow.blur);
                shadow.corner_radius = shadow.corner_radius.map(|radius| self.length(radius));
                Primitive::Shadow(shadow)
            }
            Primitive::Image(mut image) => {
                image.bounds = self.rect(image.bounds);
                Primitive::Image(image)
            }
            Primitive::GlyphRun(mut run) => {
                for glyph in &mut run.glyphs {
                    glyph.position = self.point(glyph.position);
                    glyph.size = self.size(glyph.size);
                }
                Primitive::GlyphRun(run)
            }
            Primitive::Path(path) => Primitive::Geometry(GeometryDraw {
                id: path.geometry,
                transform: self.transform(),
                color: path.fill,
                range: crate::paint::geometry::FULL_INDEX_RANGE,
            }),
            Primitive::Geometry(mut draw) => {
                draw.transform = draw.transform.then(self.transform());
                Primitive::Geometry(draw)
            }
            Primitive::Canvas(draw) => {
                let local = Self {
                    factor: self.factor,
                    pivot: LogicalPoint::ZERO,
                };
                Primitive::Canvas(CanvasDraw {
                    canvas: scale_canvas(&draw.canvas, local),
                    offset: self.point(draw.offset),
                })
            }
            _ => primitive,
        }
    }
}

fn compose_composite_scale(
    popup: Option<PopupScale>,
    animated: Vec2,
    origin: LogicalPoint,
) -> (Vec2, LogicalPoint) {
    let Some(popup) = popup else {
        return (animated, origin);
    };
    let scale = Vec2::new(popup.factor * animated.x, popup.factor * animated.y);
    let residual_x = popup.pivot.x.value() * (1.0 - popup.factor)
        + popup.factor * origin.x.value() * (1.0 - animated.x);
    let residual_y = popup.pivot.y.value() * (1.0 - popup.factor)
        + popup.factor * origin.y.value() * (1.0 - animated.y);
    let pivot_x = if (1.0 - scale.x).abs() <= f32::EPSILON {
        popup.pivot.x
    } else {
        px(residual_x / (1.0 - scale.x))
    };
    let pivot_y = if (1.0 - scale.y).abs() <= f32::EPSILON {
        popup.pivot.y
    } else {
        px(residual_y / (1.0 - scale.y))
    };
    (scale, LogicalPoint::new(pivot_x, pivot_y))
}

fn scale_canvas(
    canvas: &crate::paint::canvas::Canvas,
    scale: PopupScale,
) -> Arc<crate::paint::canvas::Canvas> {
    let mut scaled = crate::paint::canvas::Canvas::new(scale.rect(canvas.bounds()));
    for primitive in canvas.primitives() {
        scaled.push_primitive(scale.primitive(primitive.clone()));
    }
    Arc::new(scaled)
}

#[derive(Default)]
struct ClipContext {
    rects: SmallVec<[ClipNode; 8]>,
    pushed: SmallVec<[Option<ClipNode>; 8]>,
    covering: Option<DeviceRect>,
}

impl ClipContext {
    fn push(&mut self, rect: LogicalRect, corner_radius: [LogicalPx; 4], scale: DevicePixelRatio) {
        let clip = ClipNode {
            parent: ClipId::NONE,
            rect,
            corner_radius: corner_radius.map(LogicalPx::value),
            flags: 0,
        };
        if self.rects.len() >= usize::from(MAX_CLIP_DEPTH) {
            let last = self.rects.last_mut().expect("刚刚判过非空");
            let previous = *last;
            last.rect = last.rect.intersect(clip.rect);
            last.corner_radius = [0.0; 4];
            self.pushed.push(Some(previous));
            self.rebuild_covering(scale);
            return;
        }
        self.rects.push(clip);
        self.pushed.push(None);
        self.rebuild_covering(scale);
    }

    fn pop(&mut self, scale: DevicePixelRatio) {
        match self.pushed.pop() {
            Some(None) => {
                let _ = self.rects.pop();
            }
            Some(Some(previous)) => {
                if let Some(last) = self.rects.last_mut() {
                    *last = previous;
                }
            }
            None => return,
        }
        self.rebuild_covering(scale);
    }

    fn rebuild_covering(&mut self, scale: DevicePixelRatio) {
        let mut covering: Option<DeviceRect> = None;
        for rect in &self.rects {
            let physical = scale.to_covering_device_rect(rect.rect);
            covering = Some(match covering {
                Some(parent) => parent.intersect(physical),
                None => physical,
            });
        }
        self.covering = covering;
    }
}

enum Content {
    Box,
    Text(bool),
    Canvas(Arc<crate::paint::canvas::Canvas>),
    Image(ImageContent),
}

fn canvas_has_text(canvas: &crate::paint::canvas::Canvas) -> bool {
    canvas.primitives().iter().any(|primitive| match primitive {
        Primitive::Text(_) => true,
        Primitive::Canvas(inner) => canvas_has_text(inner),
        _ => false,
    })
}

fn resolved_canvas(
    canvas: &crate::paint::canvas::Canvas,
    lines: Option<&[Rc<ShapedLine>]>,
    atlases: Option<crate::window::canvas_text::GlyphAtlases>,
    next: &mut usize,
    skipped: &mut usize,
) -> crate::paint::canvas::Canvas {
    let mut resolved = crate::paint::canvas::Canvas::new(canvas.bounds());
    for primitive in canvas.primitives() {
        match primitive {
            Primitive::Text(text) => {
                let line = lines.and_then(|lines| lines.get(*next));
                *next += 1;
                let live =
                    line.filter(|line| atlases.is_none_or(|atlases| atlases.line_is_live(line)));
                match live {
                    Some(line) => push_text_glyph_runs(&mut resolved, text, line),
                    None => *skipped += 1,
                }
            }
            Primitive::Canvas(draw) => {
                let inner = resolved_canvas(&draw.canvas, lines, atlases, next, skipped);
                resolved.push_primitive(Primitive::Canvas(CanvasDraw {
                    canvas: Arc::new(inner),
                    offset: draw.offset,
                }));
            }
            other => resolved.push_primitive(other.clone()),
        }
    }
    resolved
}

struct TextPaintSnapshot {
    block: std::sync::Arc<crate::text::block::TextBlock>,
    style: std::sync::Arc<crate::text::ResolvedTextStyle>,
    generation: u32,
    color_generation: u32,
}

fn text_paint_snapshot(tree: &NodeTree, node: NodeId) -> Option<TextPaintSnapshot> {
    let slot = tree.text_slot(node)?;
    Some(TextPaintSnapshot {
        block: std::sync::Arc::clone(slot.block()?),
        style: slot.explicit_style.clone(),
        generation: slot.generation(),
        color_generation: slot.color_generation(),
    })
}

fn glyph_run_glyphs(
    quads: &[GlyphQuad],
    may_contain_blanks: bool,
    scale: DevicePixelRatio,
    mono_generation: u32,
    color_generation: u32,
    offset: LogicalPoint,
) -> Vec<PositionedGlyph> {
    let mut glyphs = Vec::with_capacity(quads.len());
    for quad in quads.iter().copied() {
        if may_contain_blanks && quad.is_blank() {
            continue;
        }
        let mut glyph = quad.positioned(scale, mono_generation, color_generation);
        glyph.position =
            LogicalPoint::new(offset.x + glyph.position.x, offset.y + glyph.position.y);
        glyphs.push(glyph);
    }
    glyphs
}

fn push_text_glyph_runs(
    canvas: &mut crate::paint::canvas::Canvas,
    text: &crate::paint::canvas::CanvasText,
    line: &ShapedLine,
) {
    for background in line
        .lines
        .iter()
        .flat_map(|shaped_line| &shaped_line.backgrounds)
        .filter(|background| background.is_visible())
    {
        canvas.push_primitive(Primitive::Quad(Quad {
            bounds: background.rect.translate(text.origin),
            corner_radius: [background.corner_radius; 4],
            paint: QuadPaint::Solid {
                fill: background.color,
                border: None,
            },
        }));
    }
    for shaped_line in &line.lines {
        for item in &shaped_line.items {
            let ShapedTextItem::GlyphRun(run) = item else {
                continue;
            };
            let glyphs = glyph_run_glyphs(
                &run.quads,
                true,
                line.scale,
                line.atlas_generation,
                line.color_atlas_generation,
                text.origin,
            );
            if glyphs.is_empty() {
                continue;
            }
            canvas.push_glyph_run(GlyphRun {
                color: run.color,
                glyphs,
            });
        }
    }
}

#[derive(Clone, Copy)]
struct NodePaintInput {
    total: LogicalPoint,
    slot_offset: LogicalPoint,
    slot: u32,
    inherited_opacity: f32,
    inherited_scale: Option<PopupScale>,
    chain: ChainId,
    in_layer: bool,
}

struct NodePaintOutput {
    children_range: crate::node::tree::ChildRange,
    child: NodePaintInput,
    child_hidden: bool,
    own_chain: ChainId,
    clip_pushed: bool,
    group: bool,
}

struct PaintCtx {
    input: NodePaintInput,
    clip: ClipContext,
    hidden: bool,
    display_none: bool,
    owned_chain: Option<ChainId>,
}

#[derive(Clone, Copy)]
struct GroupComposite {
    pivot: LogicalPoint,
    transform: TransformId,
}

#[derive(Clone, Copy)]
struct CompositeTransform {
    pivot: LogicalPoint,
    scale: Vec2,
    translate: LogicalPoint,
    popup: bool,
}

struct GroupFrame {
    node: NodeId,
    effect: EffectId,
    chain: ChainId,
    origin: LogicalPoint,
    bounds: LogicalRect,
    ops: u16,
    subtree_ops: u16,
    self_overlap: bool,
    canvas: bool,
    overlap: bool,
    complete: bool,
    cache: bool,
    content_changed: bool,
    composite: Option<GroupComposite>,
    scroll: u32,
}

struct LayerRecord {
    effect: EffectId,
    base: ChainId,
    transform: TransformId,
    pivot: [f32; 2],
    clip: ClipId,
    target: LayerTarget,
    scroll: u32,
    bounds: LogicalRect,
    cache: bool,
}

#[derive(Clone, Copy)]
struct OpKind {
    canvas: bool,
    self_overlap: bool,
    is_op: bool,
}

fn classify_op(primitive: &Primitive) -> OpKind {
    match primitive {
        Primitive::Quad(_) | Primitive::Image(_) | Primitive::Shadow(_) => OpKind {
            canvas: false,
            self_overlap: false,
            is_op: true,
        },
        Primitive::GlyphRun(_) | Primitive::Path(_) | Primitive::Geometry(_) => OpKind {
            canvas: false,
            self_overlap: true,
            is_op: true,
        },
        Primitive::Canvas(_) | Primitive::Text(_) => OpKind {
            canvas: true,
            self_overlap: true,
            is_op: true,
        },
    }
}

fn paint_children(
    context: &mut PaintContext<'_>,
    range: crate::node::tree::ChildRange,
    child_hidden: bool,
    clip: &mut ClipContext,
    child: NodePaintInput,
) -> Result<(), EngineError> {
    for index in 0..range.len() {
        let Some(child_slot) = context.tree.child_range_slice(range).get(index).copied() else {
            break;
        };
        paint_node(context, child_slot, child_hidden, clip, child)?;
    }
    Ok(())
}

fn paint_node(
    context: &mut PaintContext<'_>,
    slot: NodeSlot,
    parent_hidden: bool,
    clip: &mut ClipContext,
    input: NodePaintInput,
) -> Result<(), EngineError> {
    let Some(output) = paint_node_emit(context, slot, parent_hidden, clip, input)? else {
        return Ok(());
    };
    let mut result = Ok(());
    for index in 0..output.children_range.len() {
        let Some(child_slot) = context
            .tree
            .child_range_slice(output.children_range)
            .get(index)
            .copied()
        else {
            break;
        };
        result = paint_node(context, child_slot, output.child_hidden, clip, output.child);
        if result.is_err() {
            break;
        }
    }
    if output.child.chain != output.own_chain {
        context.tree.chains_mut().release_chain(output.child.chain);
    }
    result?;
    if output.group {
        finalize_group(context);
    }
    if output.clip_pushed {
        clip.pop(context.scale);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct NodeVisual {
    cache: bool,
    animated_scale: Vec2,
    animated_translate: LogicalPoint,
    animated: bool,
    layer_scale: Option<crate::node::tree::LayerScale>,
}

fn node_visual(traits: &PaintTraits, transform: Option<PopupTransform>) -> Option<NodeVisual> {
    if traits.flags() & PaintTraits::VISUAL == 0
        && transform
            .is_none_or(|transform| transform.paint_scale() == 1.0 && transform.opacity >= 1.0)
    {
        return None;
    }
    Some(NodeVisual {
        cache: traits.cache_bitmap(),
        animated_scale: traits.animated_scale(),
        animated_translate: traits.animated_translate(),
        animated: traits.flags() & (PaintTraits::ANIM_SCALE | PaintTraits::ANIM_TRANSLATE) != 0,
        layer_scale: traits.layer_scale(),
    })
}

struct VisualInput<'a> {
    node: NodeId,
    state: &'a crate::node::tree::PaintNodeState,
    transform: Option<PopupTransform>,
    popup_scale: Option<PopupScale>,
    previous_chain: ChainId,
    parent_chain: ChainId,
    parent_in_layer: bool,
    visual: NodeVisual,
}

struct VisualResolved {
    chain: ChainId,
    effect: EffectId,
    palette: bool,
    in_layer: bool,
    alpha: f32,
    popup_bake: Option<PopupScale>,
    group: bool,
    composite: Option<GroupComposite>,
}

#[cold]
#[inline(never)]
fn resolve_visual(context: &mut PaintContext<'_>, input: VisualInput<'_>) -> VisualResolved {
    let VisualInput {
        node,
        state,
        transform,
        popup_scale,
        previous_chain,
        parent_chain,
        parent_in_layer,
        visual,
    } = input;
    let NodeVisual {
        cache,
        animated_scale,
        animated_translate,
        animated,
        layer_scale,
    } = visual;
    let own_popup_scale = transform
        .map(PopupTransform::paint_scale)
        .filter(|scale| *scale != 1.0);
    let popup_opacity = transform.map_or(1.0, |transform| transform.opacity.clamp(0.0, 1.0));
    let non_uniform_scale = !animated_scale.is_uniform();
    let composable_content = !state.needs_screen_bake && state.geometry.is_none();
    let composite_layer =
        composable_content && (state.children_range.len() > 0 || non_uniform_scale);
    #[cfg(feature = "test-support")]
    let popup_composite_allowed = !context.tree.popup_scale_baking();
    #[cfg(not(feature = "test-support"))]
    let popup_composite_allowed = true;
    let popup_composite = own_popup_scale
        .filter(|_| popup_composite_allowed && popup_opacity > 0.0)
        .map(|factor| PopupScale {
            factor,
            pivot: transform.map_or(LogicalPoint::ZERO, |transform| transform.pivot),
        });
    let composite_transform = if composite_layer
        && (context.completes_groups() || layer_scale.is_some())
        && (animated || popup_composite.is_some())
    {
        let (scale, pivot) = compose_composite_scale(popup_composite, animated_scale, state.origin);
        Some(CompositeTransform {
            pivot,
            scale,
            translate: animated_translate,
            popup: popup_composite.is_some(),
        })
    } else if own_popup_scale.is_none()
        && !animated
        && !context.mode.is_full()
        && let Some(stale) = layer_scale
    {
        Some(CompositeTransform {
            pivot: stale.pivot,
            scale: Vec2::ONE,
            translate: LogicalPoint::ZERO,
            popup: true,
        })
    } else {
        None
    };
    if composite_transform.is_none()
        && context.mode.is_full()
        && let Some(stale) = layer_scale
    {
        context.tree.set_layer_scale(node, None);
        context
            .tree
            .chains_mut()
            .release_translate_at(stale.transform.index());
    }
    let popup_bake =
        popup_scale.filter(|_| composite_transform.is_none_or(|composite| !composite.popup));
    let plain = state.opacity == 1.0
        && previous_chain == ChainId::NONE
        && parent_chain == ChainId::NONE
        && !cache
        && composite_transform.is_none();
    let mut group = false;
    let mut composite = None;
    let (chain, effect, palette, in_layer, alpha) = if plain {
        (ChainId::NONE, EffectId::NONE, false, false, 1.0)
    } else {
        let alpha_local = (state.alpha_local * popup_opacity).clamp(0.0, 1.0);
        let palette_candidate = !parent_in_layer && !state.needs_screen_bake;
        let chain = resolve_chain(
            context,
            node,
            parent_chain,
            alpha_local,
            palette_candidate,
            cache,
            composite_transform.is_some(),
        );
        let effect = context.tree.chains().chain_effect(chain);
        let (effect_alpha, palette) = context.effect_alpha(effect);
        let palette = palette && !state.needs_screen_bake;
        let in_layer = parent_in_layer || effect_alpha.channel.is_layer();
        let alpha = if palette || state.needs_screen_bake {
            1.0
        } else if in_layer {
            state.opacity
        } else {
            effect_alpha.content()
        };
        group = (alpha_local != 1.0 || cache || composite_transform.is_some())
            && context.completes_groups();
        if let Some(composite_transform) = composite_transform {
            let pivot = composite_transform.pivot;
            let translate = composite_transform.translate;
            let transform = {
                let chains = context.tree.chains_mut();
                match layer_scale {
                    Some(existing) => {
                        chains.set_translate_at(existing.transform.index(), translate);
                        chains.set_scale_at(existing.transform.index(), composite_transform.scale);
                        existing.transform
                    }
                    None => {
                        let id = chains.alloc_translate(translate);
                        chains.set_scale_at(id.index(), composite_transform.scale);
                        id
                    }
                }
            };
            composite = Some(GroupComposite { pivot, transform });
            context.tree.set_layer_scale(
                node,
                Some(crate::node::tree::LayerScale {
                    transform,
                    pivot,
                    bounds: layer_scale.map_or(LogicalRect::default(), |existing| existing.bounds),
                }),
            );
        }
        (chain, effect, palette, in_layer, alpha)
    };
    VisualResolved {
        chain,
        effect,
        palette,
        in_layer,
        alpha,
        popup_bake,
        group,
        composite,
    }
}

fn paint_node_emit(
    context: &mut PaintContext<'_>,
    slot: NodeSlot,
    parent_hidden: bool,
    clip: &mut ClipContext,
    input: NodePaintInput,
) -> Result<Option<NodePaintOutput>, EngineError> {
    context.visited += 1;
    let traits = context.tree.paint_traits_at(slot.index() as usize);
    let transform = traits.popup();
    let animated_opacity = traits.animated_opacity();
    let visual = if traits.flags() == 0 {
        None
    } else {
        node_visual(traits, transform)
    };
    let (total, inherited_opacity) =
        transform.map_or((input.total, input.inherited_opacity), |transform| {
            (
                LogicalPoint::new(
                    input.total.x - transform.offset.x,
                    input.total.y - transform.offset.y,
                ),
                input.inherited_opacity * transform.opacity,
            )
        });
    let popup_scale = transform
        .map(|transform| PopupScale {
            factor: transform.paint_scale(),
            pivot: transform.pivot,
        })
        .filter(|scale| scale.factor != 1.0)
        .or(input.inherited_scale);
    let Some(state) = context.tree.paint_state(
        slot,
        animated_opacity,
        total,
        offset_between(total, input.slot_offset),
        inherited_opacity,
        popup_scale.map_or((1.0, LogicalPoint::ZERO), |scale| {
            (scale.factor, scale.pivot)
        }),
    ) else {
        return Ok(None);
    };
    let node = context.tree.id_of_slot(slot);
    if state.display_none {
        hide_subtree(context, node, clip, total);
        return Ok(None);
    }
    let hidden = state.visible.map_or(parent_hidden, |visible| !visible);
    if hidden {
        if !context.tree.subtree_visible_override(node) {
            hide_subtree(context, node, clip, total);
            return Ok(None);
        }
        hide_node_content(context, node, clip, total);
    }
    if clip.covering.is_some_and(crate::math::DeviceRect::is_empty)
        && transform.is_none()
        && state.scroll.is_none()
    {
        hide_subtree(context, node, clip, total);
        return Ok(None);
    }
    let scroll_layer = state
        .scroll
        .filter(|_| context.mode.is_full() && !hidden && popup_scale.is_none())
        .map(|offset| (offset, context.tree.scroll_layer_mode(node, context.scale)))
        .filter(|(_, mode)| *mode != ScrollLayerMode::None);
    if let Some((offset, mode)) = scroll_layer {
        let Some((viewport, corner_radius)) = state.clip else {
            return Ok(None);
        };
        let index = scroll_slot_for(
            context,
            node,
            offset,
            context.scale.to_covering_device_rect(viewport),
            input.slot,
        );
        match mode {
            ScrollLayerMode::Single => {
                release_scroll_tile_chains(context, node);
                let (effect, chain) = scroll_layer_chain(context, node, input.chain);
                start_group(context, node, effect, chain, total, false, None, index);
                let content = context
                    .tree
                    .scroll_slot(node)
                    .expect("eligible scroll container has a slot")
                    .content;
                if let Some(frame) = context.group_stack.last_mut() {
                    frame.bounds = LogicalRect::new(
                        px(viewport.origin.x.value() - total.x.value()),
                        px(viewport.origin.y.value() - total.y.value()),
                        content.width,
                        content.height,
                    );
                }
                clip.push(viewport, corner_radius, context.scale);
                return Ok(Some(NodePaintOutput {
                    children_range: state.children_range,
                    child: NodePaintInput {
                        total,
                        slot_offset: LogicalPoint::ZERO,
                        slot: 0,
                        inherited_opacity: state.opacity,
                        inherited_scale: None,
                        chain,
                        in_layer: true,
                    },
                    child_hidden: hidden,
                    own_chain: chain,
                    clip_pushed: true,
                    group: true,
                }));
            }
            ScrollLayerMode::Tiled { tiles, tile_height } => {
                let content = context
                    .tree
                    .scroll_slot(node)
                    .expect("eligible scroll container has a slot")
                    .content;
                let children: SmallVec<[NodeSlot; 8]> =
                    context.tree.children_slot(slot).iter().copied().collect();
                clip.push(viewport, corner_radius, context.scale);
                for tile in 0..tiles as usize {
                    let (effect, chain) = scroll_tile_chain(context, node, input.chain, tile);
                    start_group(context, node, effect, chain, total, false, None, index);
                    let top = viewport.origin.y.value() + tile as f32 * tile_height;
                    let height =
                        (content.height.value() - tile as f32 * tile_height).min(tile_height);
                    if let Some(frame) = context.group_stack.last_mut() {
                        frame.bounds = LogicalRect::new(
                            px(viewport.origin.x.value() - total.x.value()),
                            px(top - total.y.value()),
                            content.width,
                            px(height),
                        );
                    }
                    for child in children.iter().copied() {
                        let child_id = context.tree.id_of_slot(child);
                        let local = context
                            .tree
                            .subtree_bounds(child_id)
                            .translate(LogicalPoint::new(-viewport.origin.x, -viewport.origin.y));
                        let child_tile = (local.origin.y.value() / tile_height).floor() as usize;
                        if child_tile != tile {
                            continue;
                        }
                        let child_input = NodePaintInput {
                            total,
                            slot_offset: LogicalPoint::ZERO,
                            slot: 0,
                            inherited_opacity: state.opacity,
                            inherited_scale: None,
                            chain,
                            in_layer: true,
                        };
                        paint_node(context, child, hidden, clip, child_input)?;
                    }
                    finalize_group(context);
                }
                clip.pop(context.scale);
                let removed = context
                    .tree
                    .truncate_scroll_tile_chains(node, tiles as usize);
                for chain in removed {
                    context.tree.chains_mut().release_chain(chain);
                }
                context.scroll_tile_used.push(node);
                return Ok(None);
            }
            ScrollLayerMode::None => {}
        }
    }
    let previous_chain = context
        .tree
        .render_slots
        .get(slot.index() as usize)
        .map_or(ChainId::NONE, |slot| slot.chain);
    let plain_eligible =
        state.opacity == 1.0 && previous_chain == ChainId::NONE && input.chain == ChainId::NONE;
    let (chain, effect, palette, in_layer, alpha, popup_bake, group, composite) =
        if plain_eligible && visual.is_none() {
            (
                ChainId::NONE,
                EffectId::NONE,
                false,
                false,
                1.0,
                popup_scale,
                false,
                None,
            )
        } else {
            let visual = visual.unwrap_or(NodeVisual {
                cache: false,
                animated_scale: Vec2::ONE,
                animated_translate: LogicalPoint::ZERO,
                animated: false,
                layer_scale: None,
            });
            let resolved = resolve_visual(
                context,
                VisualInput {
                    node,
                    state: &state,
                    transform,
                    popup_scale,
                    previous_chain,
                    parent_chain: input.chain,
                    parent_in_layer: input.in_layer,
                    visual,
                },
            );
            (
                resolved.chain,
                resolved.effect,
                resolved.palette,
                resolved.in_layer,
                resolved.alpha,
                resolved.popup_bake,
                resolved.group,
                resolved.composite,
            )
        };
    let effect_index = if palette || state.needs_screen_bake {
        context.tree.chains().chain_effect_index(chain)
    } else {
        crate::paint::scene::CHUNK_EFFECT_NONE
    };
    let (node_slot, node_slot_offset) = if state.needs_screen_bake {
        (0, LogicalPoint::ZERO)
    } else {
        (input.slot, input.slot_offset)
    };
    let reusable = state.reusable
        && state.chunk_head.is_none_or(|id| {
            context.tree.chunks.chunk_scroll(id) == node_slot
                && context.tree.chunks.get(id).is_some_and(|chunk| {
                    chunk.chain == chain && chunk.baked_alpha.to_bits() == alpha.to_bits()
                })
        });
    if !hidden {
        if context.mode.is_full()
            && let Some(render) = context.tree.render_slots.get_mut(slot.index() as usize)
        {
            render.order_pos = u32::try_from(context.order.len()).unwrap_or(u32::MAX);
        }
        if group {
            start_group(
                context,
                node,
                effect,
                chain,
                total,
                visual.is_some_and(|v| v.cache),
                composite,
                0,
            );
        }
        if state.needs_screen_bake {
            clear_palette_ancestors(context, effect);
        }
        if let Some(geometry) = state.geometry {
            if reusable && !context.group_stack.is_empty() {
                note_reusable_chunk_ops(context, node, total);
            }
            context.emitted += 1;
            paint_geometry_node(
                context, node, reusable, geometry, clip, total, alpha, chain, popup_bake,
            )?;
        } else if reusable {
            if !context.group_stack.is_empty() {
                note_reusable_chunk_ops(context, node, total);
            }
            if let Some(head) = state.chunk_head {
                if state.needs_screen_bake {
                    if context.mode.is_full() {
                        for chunk in context.tree.chunks.chain(head) {
                            context.order.push(chunk);
                        }
                    }
                } else {
                    let chunks: SmallVec<[ChunkId; 4]> = context.tree.chunks.chain(head).collect();
                    for chunk in chunks {
                        if context.mode.is_full() {
                            context.order.push(chunk);
                        }
                        set_chunk_effect(context, chunk, effect_index);
                    }
                    if context
                        .tree
                        .chunk_origin_at(slot.index() as usize)
                        .is_some()
                    {
                        sync_chunk_translate(
                            context,
                            node,
                            head,
                            state.origin,
                            total,
                            input.slot_offset,
                            clip.covering,
                        );
                        sync_chunk_scale(context, node, head, total, clip.covering);
                    }
                }
            }
            if visual.is_some_and(|v| v.layer_scale.is_some()) {
                let damage = context
                    .tree
                    .get(node)
                    .map_or_else(|_| LogicalRect::default(), |target| target.damage());
                if !damage.is_empty() {
                    context
                        .damage
                        .push_logical(damage, physical_px(1.0), clip.covering);
                    context.tree.clear_paint(node);
                }
            }
            #[cfg(feature = "test-support")]
            if let Some(chunk) = state.chunk_head {
                let primitives = context
                    .tree
                    .chunks
                    .chunk_primitives(chunk)
                    .map_or(0, <[Primitive]>::len);
                context.log.chunks.push(ChunkPaintEntry {
                    chunk,
                    node,
                    outcome: ChunkOutcome::Reused,
                    primitives,
                });
            }
        } else {
            context.emitted += 1;
            rebuild_chunk(
                context,
                node,
                clip,
                total,
                node_slot,
                node_slot_offset,
                alpha,
                chain,
                popup_bake,
                effect_index,
                composite.is_some(),
            )?;
        }
    }

    let children_range = state.children_range;
    if let Some((padding_box, corner_radius)) = state.clip {
        clip.push(padding_box, corner_radius, context.scale);
    }

    let mut child_total = total;
    let mut child_slot = if state.needs_screen_bake {
        0
    } else {
        input.slot
    };
    let mut child_slot_offset = if state.needs_screen_bake {
        LogicalPoint::ZERO
    } else {
        input.slot_offset
    };
    if let Some(own) = state.scroll {
        let viewport = clip.covering.unwrap_or_else(|| {
            state.clip.map_or_else(
                || DeviceRect::new(dp(0), dp(0), dp(0), dp(0)),
                |(rect, _)| context.scale.to_covering_device_rect(rect),
            )
        });
        let index = scroll_slot_for(context, node, own, viewport, input.slot);
        child_total = LogicalPoint::new(total.x + own.x, total.y + own.y);
        child_slot = index;
        child_slot_offset = own;
    }
    let child_chain = if state.clip.is_none() && state.scroll.is_none() {
        chain
    } else {
        clip_chain_for(
            context,
            chain,
            state
                .clip
                .map(|(rect, radii)| (rect.translate(total), radii)),
            state.scroll.is_some(),
        )
    };
    let child_in_layer = in_layer && !palette;
    Ok(Some(NodePaintOutput {
        children_range,
        child: NodePaintInput {
            total: child_total,
            slot_offset: child_slot_offset,
            slot: child_slot,
            inherited_opacity: state.opacity,
            inherited_scale: popup_bake,
            chain: child_chain,
            in_layer: child_in_layer,
        },
        child_hidden: hidden,
        own_chain: chain,
        clip_pushed: state.clip.is_some(),
        group,
    }))
}
fn paint_dirty(
    context: &mut PaintContext<'_>,
    dirty: &[NodeId],
    upgrades: &[NodeId],
) -> Result<(), EngineError> {
    for node in dirty.iter().copied() {
        if upgrades
            .iter()
            .any(|root| *root == node || context.tree.is_ancestor(*root, node))
        {
            continue;
        }
        let mut ctx = ancestor_paint_ctx(context, node);
        let result = paint_dirty_node(context, node, &mut ctx);
        if let Some(chain) = ctx.owned_chain.take() {
            context.tree.chains_mut().release_chain(chain);
        }
        result?;
    }
    Ok(())
}

fn paint_dirty_node(
    context: &mut PaintContext<'_>,
    node: NodeId,
    ctx: &mut PaintCtx,
) -> Result<(), EngineError> {
    if ctx.display_none {
        hide_subtree(context, node, &ctx.clip, ctx.input.total);
        return Ok(());
    }
    let mut clip = std::mem::take(&mut ctx.clip);
    let Some(output) = paint_node_emit(context, node.into(), ctx.hidden, &mut clip, ctx.input)?
    else {
        return Ok(());
    };
    let mut result = Ok(());
    if output.child_hidden {
        result = paint_children(
            context,
            output.children_range,
            true,
            &mut clip,
            output.child,
        );
    }
    if output.child.chain != output.own_chain {
        context.tree.chains_mut().release_chain(output.child.chain);
    }
    result?;
    if output.group {
        finalize_group(context);
    }
    if output.clip_pushed {
        clip.pop(context.scale);
    }
    Ok(())
}

fn apply_effect_updates(context: &mut PaintContext<'_>, work: &[NodeId]) -> usize {
    let mut updates = 0usize;
    for node in work.iter().copied() {
        context.tree.clear_effect(node);
        let mut ctx = ancestor_paint_ctx(context, node);
        let owned = ctx.owned_chain.take();
        if ctx.display_none || ctx.hidden {
            if let Some(chain) = owned {
                context.tree.chains_mut().release_chain(chain);
            }
            continue;
        }
        let chain = context
            .tree
            .render_slots
            .get(node.index() as usize)
            .map_or(ChainId::NONE, |slot| slot.chain);
        let effect = context.tree.chains().chain_effect(chain);
        let Some(effect) = context.tree.chains().effect_node(effect) else {
            continue;
        };
        let layer_scale = context.tree.layer_scale(node);
        let bounds = if effect.channel.is_layer() && !effect.target.is_none() {
            layer_scale.map_or(effect.target.logical_rect(), |layer| {
                let scale = context
                    .tree
                    .chains()
                    .palettes()
                    .transform_scale(layer.transform);
                let translate = context.tree.animated_translate_at(node.index() as usize);
                layer.composite_box(scale, translate)
            })
        } else {
            effect.content_bounds_local.translate(ctx.input.total)
        };
        if !bounds.is_empty() {
            context
                .damage
                .push_logical(bounds, physical_px(1.0), ctx.clip.covering);
        }
        if let Some(chain) = owned {
            context.tree.chains_mut().release_chain(chain);
        }
        updates = updates.saturating_add(1);
    }
    updates
}

fn ancestor_paint_ctx(context: &mut PaintContext<'_>, node: NodeId) -> PaintCtx {
    let mut chain: SmallVec<[NodeId; 16]> = SmallVec::new();
    let mut cursor = context.tree.parent(node);
    while let Some(current) = cursor {
        chain.push(current);
        cursor = context.tree.parent(current);
    }
    let mut input = NodePaintInput {
        total: LogicalPoint::ZERO,
        slot_offset: LogicalPoint::ZERO,
        slot: 0,
        inherited_opacity: 1.0,
        inherited_scale: None,
        chain: ChainId::NONE,
        in_layer: false,
    };
    let mut clip = ClipContext::default();
    let mut hidden = false;
    let mut display_none = false;
    let mut owned_chain: Option<ChainId> = None;
    for current in chain.iter().rev().copied() {
        let traits = context.tree.paint_traits_at(current.index() as usize);
        let transform = traits.popup();
        let animated_opacity = traits.animated_opacity();
        let cache = traits.cache_bitmap();
        let (total, opacity) = transform.map_or((input.total, input.inherited_opacity), |t| {
            (
                LogicalPoint::new(input.total.x - t.offset.x, input.total.y - t.offset.y),
                input.inherited_opacity * t.opacity,
            )
        });
        let scale = transform
            .map(|t| PopupScale {
                factor: t.paint_scale(),
                pivot: t.pivot,
            })
            .filter(|scale| scale.factor != 1.0)
            .or(input.inherited_scale);
        let Some(state) = context.tree.paint_state(
            current.into(),
            animated_opacity,
            total,
            offset_between(total, input.slot_offset),
            opacity,
            scale.map_or((1.0, LogicalPoint::ZERO), |s| (s.factor, s.pivot)),
        ) else {
            display_none = true;
            break;
        };
        display_none |= state.display_none;
        hidden = state.visible.map_or(hidden, |visible| !visible);
        if let Some((padding_box, corner_radius)) = state.clip {
            clip.push(padding_box, corner_radius, context.scale);
        }
        input.total = total;
        input.inherited_opacity = state.opacity;
        input.inherited_scale = scale;
        let popup_opacity = transform.map_or(1.0, |t| t.opacity.clamp(0.0, 1.0));
        let alpha_local = (state.alpha_local * popup_opacity).clamp(0.0, 1.0);
        let palette_candidate = !input.in_layer && !state.needs_screen_bake;
        let chunk_chain = resolve_chain(
            context,
            current,
            input.chain,
            alpha_local,
            palette_candidate,
            cache,
            false,
        );
        input.in_layer |= context.tree.chains().chain_layer(chunk_chain);
        if let Some(own) = state.scroll {
            let viewport = clip.covering.unwrap_or_else(|| {
                state.clip.map_or_else(
                    || DeviceRect::new(dp(0), dp(0), dp(0), dp(0)),
                    |(rect, _)| context.scale.to_covering_device_rect(rect),
                )
            });
            let index = scroll_slot_for(context, current, own, viewport, input.slot);
            input.total = LogicalPoint::new(input.total.x + own.x, input.total.y + own.y);
            input.slot = index;
            input.slot_offset = own;
        }
        let child_chain = clip_chain_for(
            context,
            chunk_chain,
            state
                .clip
                .map(|(rect, radii)| (rect.translate(total), radii)),
            state.scroll.is_some(),
        );
        if child_chain != chunk_chain {
            if let Some(previous) = owned_chain.take() {
                context.tree.chains_mut().release_chain(previous);
            }
            owned_chain = Some(child_chain);
        }
        input.chain = child_chain;
    }
    PaintCtx {
        input,
        clip,
        hidden,
        display_none,
        owned_chain,
    }
}

impl PaintContext<'_> {
    fn completes_groups(&self) -> bool {
        self.mode.is_full() || self.upgrading
    }

    fn effect_alpha(&mut self, effect: EffectId) -> (crate::render::chain::EffectAlpha, bool) {
        if let Some((cached, alpha, layer_pass)) = self.effect_cache
            && cached == effect
        {
            return (alpha, layer_pass);
        }
        let alpha = self.tree.chains().effect_alpha(effect);
        let layer_pass = self
            .tree
            .chains()
            .effect_node(effect)
            .is_some_and(|node| node.layer_pass());
        self.effect_cache = Some((effect, alpha, layer_pass));
        (alpha, layer_pass)
    }

    fn release_chunk(&mut self, node: NodeId, id: ChunkId, published: bool) {
        let translate = self.tree.chunks.chunk_translate(id);
        if translate != crate::paint::scene::CHUNK_TRANSLATE_NONE {
            self.tree.chains_mut().release_translate_at(translate);
        }
        let _ = self.tree.detach_chunk(node, id);
        self.tree.chunks.release_chunk(id);
        if !self.mode.is_full() {
            self.released_chunks.push(id);
            if published {
                self.removed_chunks.push(id);
            }
        }
    }
}

fn resolve_chain(
    context: &mut PaintContext<'_>,
    node: NodeId,
    parent_chain: ChainId,
    alpha_local: f32,
    palette_candidate: bool,
    cache: bool,
    force: bool,
) -> ChainId {
    let previous = context
        .tree
        .render_slots
        .get(node.index() as usize)
        .map_or(ChainId::NONE, |slot| slot.chain);
    if !force
        && !cache
        && alpha_local == 1.0
        && previous == ChainId::NONE
        && parent_chain == ChainId::NONE
    {
        return ChainId::NONE;
    }
    if !force && !cache && alpha_local == 1.0 && previous == parent_chain {
        return parent_chain;
    }
    let mut reset_cache = false;
    let (chain, created) = {
        let chains = context.tree.chains_mut();
        let parent_effect = chains.chain_effect(parent_chain);
        let existing = chains.chain_effect(previous);
        let existing_cache = existing != EffectId::NONE
            && chains
                .effect_node(existing)
                .is_some_and(|effect| effect.cache_group());
        let same_parent = existing != EffectId::NONE
            && chains
                .effect_node(existing)
                .is_some_and(|effect| effect.parent == parent_effect);
        let reuse = if cache {
            existing_cache
        } else if force {
            same_parent
        } else {
            alpha_local != 1.0 && same_parent
        };
        if reuse && cache {
            let parent_value = chains
                .chain_value(parent_chain)
                .copied()
                .unwrap_or(crate::render::chain::Chain::IDENTITY);
            chains.set_effect_parent(existing, parent_effect);
            if let Some(effect) = chains.effect_node(existing) {
                let flags = effect.flags;
                let channel = effect.channel;
                let target = effect.target;
                chains.set_effect_layer(existing, channel, flags, target);
            }
            chains.set_effect_alpha(existing, alpha_local);
            let chain = chains.intern_chain(crate::render::chain::Chain {
                transform: parent_value.transform,
                clip: parent_value.clip,
                effect: existing,
                scroll: parent_value.scroll,
            });
            reset_cache = true;
            (chain, true)
        } else if reuse {
            reset_cache = chains.set_effect_alpha(existing, alpha_local);
            (previous, false)
        } else if cache || alpha_local != 1.0 || force {
            let layer_flags = if palette_candidate {
                crate::render::chain::EFFECT_FLAG_LAYER_PASS
                    | crate::render::chain::EFFECT_FLAG_PALETTE_SUBTREE
            } else {
                0
            };
            let flags = layer_flags
                | if cache {
                    crate::render::chain::EFFECT_FLAG_CACHE_GROUP
                } else {
                    0
                };
            let effect = chains.alloc_effect(EffectNode::new(parent_effect, alpha_local, flags));
            reset_cache = true;
            let chain = chains.extend_chain(
                parent_chain,
                ChainOwn {
                    effect: Some(effect),
                    ..ChainOwn::default()
                },
            );
            (chain, true)
        } else {
            (parent_chain, false)
        }
    };
    if reset_cache {
        context.effect_cache = None;
    }
    if chain != previous {
        let chains = context.tree.chains_mut();
        if !created {
            chains.retain_chain(chain);
        }
        chains.release_chain(previous);
    } else if created {
        context.tree.chains_mut().release_chain(chain);
    }
    if let Some(slot) = context.tree.render_slots.get_mut(node.index() as usize) {
        slot.chain = chain;
    }
    chain
}

fn scroll_layer_chain(
    context: &mut PaintContext<'_>,
    node: NodeId,
    parent_chain: ChainId,
) -> (EffectId, ChainId) {
    let previous = context
        .tree
        .render_slots
        .get(node.index() as usize)
        .map_or(ChainId::NONE, |slot| slot.chain);
    let parent_effect = context.tree.chains().chain_effect(parent_chain);
    let existing = context.tree.chains().chain_effect(previous);
    let effect = if existing != EffectId::NONE
        && context
            .tree
            .chains()
            .effect_node(existing)
            .is_some_and(|effect| effect.parent == parent_effect && effect.layer_pass())
    {
        existing
    } else {
        context.tree.chains_mut().alloc_effect(EffectNode::new(
            parent_effect,
            1.0,
            crate::render::chain::EFFECT_FLAG_LAYER_PASS
                | crate::render::chain::EFFECT_FLAG_PALETTE_SUBTREE,
        ))
    };
    let chain = context.tree.chains_mut().extend_chain(
        parent_chain,
        ChainOwn {
            effect: Some(effect),
            ..ChainOwn::default()
        },
    );
    if previous != ChainId::NONE {
        context.tree.chains_mut().release_chain(previous);
    }
    if let Some(slot) = context.tree.render_slots.get_mut(node.index() as usize) {
        slot.chain = chain;
    }
    (effect, chain)
}

fn release_scroll_tile_chains(context: &mut PaintContext<'_>, node: NodeId) {
    for chain in context.tree.take_scroll_tile_chains(node) {
        context.tree.chains_mut().release_chain(chain);
    }
}

fn scroll_tile_chain(
    context: &mut PaintContext<'_>,
    node: NodeId,
    parent_chain: ChainId,
    tile: usize,
) -> (EffectId, ChainId) {
    let parent_effect = context.tree.chains().chain_effect(parent_chain);
    let previous = context
        .tree
        .scroll_tile_chain(node, tile)
        .unwrap_or(ChainId::NONE);
    let previous_effect = context.tree.chains().chain_effect(previous);
    let effect = if previous_effect != EffectId::NONE
        && context
            .tree
            .chains()
            .effect_node(previous_effect)
            .is_some_and(|effect| effect.parent == parent_effect && effect.layer_pass())
    {
        previous_effect
    } else {
        context.tree.chains_mut().alloc_effect(EffectNode::new(
            parent_effect,
            1.0,
            crate::render::chain::EFFECT_FLAG_LAYER_PASS
                | crate::render::chain::EFFECT_FLAG_PALETTE_SUBTREE,
        ))
    };
    let chain = context.tree.chains_mut().extend_chain(
        parent_chain,
        ChainOwn {
            effect: Some(effect),
            ..ChainOwn::default()
        },
    );
    if previous != ChainId::NONE {
        context.tree.chains_mut().release_chain(previous);
    }
    context.tree.set_scroll_tile_chain(node, tile, chain);
    (effect, chain)
}

fn clip_chain_for(
    context: &mut PaintContext<'_>,
    parent_chain: ChainId,
    clip: Option<(LogicalRect, [LogicalPx; 4])>,
    scrolls: bool,
) -> ChainId {
    let chains = context.tree.chains_mut();
    if scrolls {
        return chains.extend_chain(
            parent_chain,
            ChainOwn {
                clear_clip: true,
                ..ChainOwn::default()
            },
        );
    }
    if let Some((rect, corner_radius)) = clip {
        let parent = chains.chain_clip(parent_chain);
        let folded = (chains.clip_depth(parent) >= MAX_CLIP_DEPTH)
            .then(|| chains.clip_node_value(parent).copied())
            .flatten();
        let (parent, rect, corner_radius) = match folded {
            Some(last) => (last.parent, last.rect.intersect(rect), [LogicalPx::ZERO; 4]),
            None => (parent, rect, corner_radius),
        };
        let node = ClipNode {
            parent,
            rect,
            corner_radius: corner_radius.map(LogicalPx::value),
            flags: 0,
        };
        return chains.extend_chain(
            parent_chain,
            ChainOwn {
                clip: Some(node),
                ..ChainOwn::default()
            },
        );
    }
    parent_chain
}

fn start_group(
    context: &mut PaintContext<'_>,
    node: NodeId,
    effect: EffectId,
    chain: ChainId,
    origin: LogicalPoint,
    cache: bool,
    composite: Option<GroupComposite>,
    scroll: u32,
) {
    context.group_stack.push(GroupFrame {
        node,
        effect,
        chain,
        origin,
        bounds: LogicalRect::default(),
        ops: 0,
        subtree_ops: 0,
        self_overlap: false,
        canvas: false,
        overlap: false,
        complete: context.completes_groups(),
        cache,
        content_changed: false,
        composite,
        scroll,
    });
}

fn mark_group_content_changed(context: &mut PaintContext<'_>) {
    for frame in context.group_stack.iter_mut() {
        frame.content_changed = true;
    }
}

fn clear_palette_ancestors(context: &mut PaintContext<'_>, effect: EffectId) {
    let mut effects: SmallVec<[EffectId; 8]> = SmallVec::new();
    {
        let chains = context.tree.chains();
        let mut cursor = effect;
        let mut depth = 0u8;
        while depth < crate::render::chain::MAX_CHAIN_DEPTH {
            let Some(node) = chains.effect_node(cursor) else {
                break;
            };
            effects.push(cursor);
            cursor = node.parent;
            depth = depth.saturating_add(1);
        }
    }
    let chains = context.tree.chains_mut();
    for id in effects {
        let layer_pass = chains.effect_node(id).is_some_and(|node| node.layer_pass());
        if !layer_pass {
            chains.clear_palette_subtree(id);
        }
    }
}

fn set_chunk_effect(context: &mut PaintContext<'_>, id: ChunkId, effect: u32) {
    context.tree.chunks.set_chunk_effect(id, effect);
}

fn sync_chunk_translate(
    context: &mut PaintContext<'_>,
    node: NodeId,
    head: ChunkId,
    origin: LogicalPoint,
    total: LogicalPoint,
    slot_offset: LogicalPoint,
    clip: Option<DeviceRect>,
) {
    let Some(stored_origin) = context.tree.chunk_origin(node) else {
        return;
    };
    let animated = context.tree.animated_translate_at(node.index() as usize);
    let translate = LogicalPoint::new(
        origin.x - (total.x - slot_offset.x) + animated.x,
        origin.y - (total.y - slot_offset.y) + animated.y,
    );
    let index = context.tree.chunks.chunk_translate(head);
    if index == crate::paint::scene::CHUNK_TRANSLATE_NONE {
        return;
    }
    context.tree.chains_mut().set_translate_base_at(
        index,
        LogicalPoint::new(
            origin.x - (total.x - slot_offset.x),
            origin.y - (total.y - slot_offset.y),
        ),
    );
    if context.tree.chains().translate_at(index) == Some(translate) && stored_origin == origin {
        return;
    }
    context.tree.chains_mut().set_translate_at(index, translate);
    let shift = LogicalPoint::new(origin.x - stored_origin.x, origin.y - stored_origin.y);
    if let Some(extent) = context.tree.painted_extent(node) {
        let bounds = extent.layout_bounds();
        extent.push_damage(context.damage, negate(total), clip);
        if let Some(moved) = PaintedExtent::new(bounds.translate(shift)) {
            moved.push_damage(context.damage, negate(total), clip);
        }
    }
    if let Ok(target) = context.tree.get(node) {
        let damage = target.damage();
        if !damage.is_empty() {
            context
                .damage
                .push_logical(damage.translate(negate(total)), physical_px(1.0), clip);
        }
    }
    context.tree.set_chunk_origin(node, Some(origin));
    context.tree.set_chunk_offset(node, origin);
    context.tree.clear_paint(node);
}

fn sync_chunk_scale(
    context: &mut PaintContext<'_>,
    node: NodeId,
    head: ChunkId,
    total: LogicalPoint,
    clip: Option<DeviceRect>,
) {
    let scale = context.tree.animated_scale_at(node.index() as usize);
    let index = context.tree.chunks.chunk_translate(head);
    if index == crate::paint::scene::CHUNK_TRANSLATE_NONE {
        return;
    }
    let previous = context.tree.chains().scale_at(index).unwrap_or(Vec2::ONE);
    if previous == scale {
        return;
    }
    context.tree.chains_mut().set_scale_at(index, scale);
    if let Some(extent) = context.tree.painted_extent(node) {
        let bounds = extent.layout_bounds();
        for value in [previous, scale] {
            if let Some(painted) = PaintedExtent::new(bounds.scaled_about_origin(value)) {
                painted.push_damage(context.damage, negate(total), clip);
            }
        }
    }
    if let Ok(target) = context.tree.get(node) {
        let damage = target.damage();
        if !damage.is_empty() {
            context
                .damage
                .push_logical(damage.translate(negate(total)), physical_px(1.0), clip);
        }
    }
    context.tree.clear_paint(node);
}

fn judge_channel(frame: &GroupFrame) -> Channel {
    if frame.canvas || frame.self_overlap {
        return Channel::Layer;
    }
    if frame.ops >= 2 && frame.overlap {
        return Channel::Layer;
    }
    Channel::Linear
}

fn finalize_group(context: &mut PaintContext<'_>) {
    let Some(frame) = context.group_stack.pop() else {
        return;
    };
    if frame.effect.is_none() || !frame.complete {
        return;
    }
    let cache = frame.cache;
    let channel = if cache || frame.composite.is_some() || frame.scroll != 0 {
        Channel::Layer
    } else {
        judge_channel(&frame)
    };
    let previous_flags = context
        .tree
        .chains()
        .effect_node(frame.effect)
        .map_or(0, |node| node.flags);
    let layer_pass = previous_flags & crate::render::chain::EFFECT_FLAG_LAYER_PASS;
    let palette_subtree = if layer_pass != 0 {
        crate::render::chain::EFFECT_FLAG_PALETTE_SUBTREE
    } else {
        0
    };
    let cache_flag = if cache {
        crate::render::chain::EFFECT_FLAG_CACHE_GROUP
    } else {
        0
    };
    let flags = if frame.canvas {
        crate::render::chain::EFFECT_FLAG_HAS_CANVAS
    } else {
        0
    } | layer_pass
        | palette_subtree
        | cache_flag;
    let composite = if channel.is_layer() {
        context.tree.chains().effect_alpha(frame.effect).composite()
    } else {
        1.0
    };
    let target = if channel.is_layer() && composite > 0.0 {
        LayerTarget::bucket(frame.bounds.translate(frame.origin), context.scale)
    } else {
        LayerTarget::NONE
    };
    let switched = context
        .tree
        .chains_mut()
        .set_effect_layer(frame.effect, channel, flags, target);
    if switched {
        context.effect_cache = None;
    }
    if cache && frame.content_changed {
        context.tree.chains_mut().bump_content_epoch(frame.effect);
        context.tree.note_cache_invalidation();
    }
    if channel.is_layer() {
        let chains = context.tree.chains();
        let chain = chains.chain_value(frame.chain).copied();
        let (transform, pivot) =
            frame
                .composite
                .map_or((TransformId::NONE, [0.0, 0.0]), |composite| {
                    (
                        composite.transform,
                        [composite.pivot.x.value(), composite.pivot.y.value()],
                    )
                });
        let clip = chain.map_or(ClipId::NONE, |chain| chain.clip);
        if let Some(composite) = frame.composite {
            context.tree.set_layer_scale(
                frame.node,
                Some(crate::node::tree::LayerScale {
                    transform: composite.transform,
                    pivot: composite.pivot,
                    bounds: target.logical_rect(),
                }),
            );
        }
        context.layer_records.push(LayerRecord {
            effect: frame.effect,
            base: frame.chain,
            transform,
            pivot,
            clip,
            target,
            scroll: frame.scroll,
            bounds: frame.bounds,

            cache,
        });
    }
    let Some(parent) = context.group_stack.last_mut() else {
        context.tree.chains_mut().set_effect_content(
            frame.effect,
            frame.bounds,
            frame.ops,
            frame.subtree_ops,
        );
        return;
    };
    parent.ops = parent.ops.saturating_add(1);
    parent.subtree_ops = parent.subtree_ops.saturating_add(frame.subtree_ops);
    let child_bounds = frame.bounds;
    context.tree.chains_mut().set_effect_content(
        frame.effect,
        child_bounds,
        frame.ops,
        frame.subtree_ops,
    );
    if child_bounds.is_empty() {
        return;
    }
    let local = child_bounds.translate(LogicalPoint::new(
        frame.origin.x - parent.origin.x,
        frame.origin.y - parent.origin.y,
    ));
    if !parent.bounds.is_empty() && parent.bounds.intersects(local) {
        parent.overlap = true;
    }
    parent.bounds = parent.bounds.union(local);
}

fn painted_chunks(tree: &crate::node::tree::NodeTree, dirty: &[NodeId]) -> SmallVec<[ChunkId; 16]> {
    let mut chunks: SmallVec<[ChunkId; 16]> = SmallVec::new();
    for node in dirty.iter().copied() {
        for index in 0..tree.chunk_count(node) {
            if let Some(chunk) = tree.chunk_at(node, index) {
                chunks.push(chunk);
            }
        }
    }
    chunks
}

fn build_layer_ops(context: &mut PaintContext<'_>, order: &[ChunkId]) -> Vec<LayerOp> {
    let records = std::mem::take(&mut context.layer_records);
    if records.is_empty() {
        return Vec::new();
    }
    let mut record_of: ahash::HashMap<u32, usize> = ahash::HashMap::default();
    record_of.reserve(records.len());
    for (index, record) in records.iter().enumerate() {
        record_of.insert(record.effect.index(), index);
    }
    let mut depth = vec![0u8; records.len()];
    let mut nested = vec![0u16; records.len()];
    let mut parent_slots = vec![0u32; records.len()];
    for (index, record) in records.iter().enumerate() {
        let mut cursor = record.effect;
        let mut steps = 0u8;
        let mut levels = 0u8;
        let mut nearest = None;
        loop {
            if steps >= crate::render::chain::MAX_CHAIN_DEPTH {
                break;
            }
            let chains = context.tree.chains();
            let Some(node) = chains.effect_node(cursor) else {
                break;
            };
            steps = steps.saturating_add(1);
            cursor = node.parent;
            if cursor.is_none() {
                break;
            }
            if let Some(parent) = record_of.get(&cursor.index()).copied() {
                levels = levels.saturating_add(1);
                if nearest.is_none() {
                    nearest = Some(parent);
                    parent_slots[index] = records[parent].effect.index().saturating_add(1);
                }
            }
        }
        depth[index] = levels;
        if let Some(parent) = nearest {
            nested[parent] = nested[parent].saturating_add(1);
        }
    }
    let mut content: Vec<SmallVec<[LayerContent; 4]>> = Vec::with_capacity(records.len());
    content.resize_with(records.len(), SmallVec::new);
    for chunk in order.iter().copied() {
        let chains = context.tree.chains();
        let Some(chain) = context.tree.chunks.get(chunk).map(|stored| stored.chain) else {
            continue;
        };
        let Some(layer) = nearest_layer_of_chain(chains, chain) else {
            continue;
        };
        let Some(index) = record_of.get(&layer.index()).copied() else {
            continue;
        };
        let Some(value) = chains.chain_value(chain) else {
            continue;
        };
        let palettes = chains.palettes();
        let translate = rebase_translate(
            palettes.transform(records[index].transform),
            palettes.transform(value.transform),
        );
        let mut clips = SmallVec::new();
        layer_clips(chains, value.clip, records[index].clip, &mut clips);
        content[index].push(LayerContent {
            chunk,
            translate,
            clips,
        });
    }
    let mut ops = Vec::with_capacity(records.len());
    for (index, record) in records.into_iter().enumerate() {
        let chains = context.tree.chains();
        let effect = chains.effect_node(record.effect).copied();
        let content_epoch = effect.map_or(0, |node| node.content_epoch);
        let structure_epoch = effect.map_or(0, |node| node.structure_epoch);
        let alpha_animated = chains.effect_alpha_slot(record.effect) != 0;
        let composite = chains.effect_alpha(record.effect).composite();
        ops.push(LayerOp {
            effect: record.effect,
            base: record.base,
            transform: record.transform,
            pivot: record.pivot,
            clip: record.clip,
            target: record.target,
            scroll: record.scroll,
            composite,
            alpha_animated,
            transform_animated: false,
            depth: depth[index],
            nested: nested[index],
            parent: parent_slots[index],
            bounds: record.bounds,
            content_epoch,
            structure_epoch,
            cache: record.cache,
            content: std::mem::take(&mut content[index]),
        });
    }
    ops
}

fn note_group_op(context: &mut PaintContext<'_>, total: LogicalPoint, primitive: &Primitive) {
    if context.group_stack.is_empty() {
        return;
    }
    let kind = classify_op(primitive);
    if !kind.is_op {
        return;
    }
    let scale = context.scale;
    let geometry = context.geometry;
    for frame in context.group_stack.iter_mut() {
        if kind.canvas {
            frame.canvas = true;
        }
        frame.subtree_ops = frame.subtree_ops.saturating_add(1);
    }
    let Some(frame) = context.group_stack.last_mut() else {
        return;
    };
    frame.ops = frame.ops.saturating_add(1);
    frame.self_overlap |= kind.self_overlap;
    if frame.overlap {
        return;
    }
    let extent = primitive_extent(primitive, scale, geometry);
    if extent.is_empty() {
        return;
    }
    let local = extent.translate(LogicalPoint::new(
        total.x - frame.origin.x,
        total.y - frame.origin.y,
    ));
    if !frame.bounds.is_empty() && frame.bounds.intersects(local) {
        frame.overlap = true;
    }
    frame.bounds = frame.bounds.union(local);
}

fn note_reusable_chunk_ops(context: &mut PaintContext<'_>, node: NodeId, total: LogicalPoint) {
    if !context.completes_groups() || context.group_stack.is_empty() {
        return;
    }
    for index in 0..context.tree.chunk_count(node) {
        let Some(chunk) = context.tree.chunk_at(node, index) else {
            continue;
        };
        let Some(stored) = context.tree.chunks.get(chunk) else {
            continue;
        };
        let ops = u16::try_from(stored.payload.len()).unwrap_or(u16::MAX);
        let kind = OpKind {
            canvas: stored.flags & crate::paint::scene::CHUNK_FLAG_SCREEN_BAKED != 0,
            self_overlap: stored.flags & crate::paint::scene::CHUNK_FLAG_HAS_GLYPHS != 0,
            is_op: true,
        };
        let bounds = stored.painted_bounds_local;
        for frame in context.group_stack.iter_mut() {
            if kind.canvas {
                frame.canvas = true;
            }
            frame.subtree_ops = frame.subtree_ops.saturating_add(ops);
        }
        let Some(frame) = context.group_stack.last_mut() else {
            return;
        };
        frame.ops = frame.ops.saturating_add(ops);
        frame.self_overlap |= kind.self_overlap;
        if bounds.is_empty() {
            continue;
        }
        let local = bounds.translate(LogicalPoint::new(
            total.x - frame.origin.x,
            total.y - frame.origin.y,
        ));
        if !frame.bounds.is_empty() && frame.bounds.intersects(local) {
            frame.overlap = true;
        }
        frame.bounds = frame.bounds.union(local);
    }
}

fn scroll_slot_for(
    context: &mut PaintContext<'_>,
    node: NodeId,
    offset: LogicalPoint,
    viewport: DeviceRect,
    parent: u32,
) -> u32 {
    let state = crate::render::delta::ScrollSlotPaint {
        offset,
        viewport,
        parent,
    };
    let cached = context.tree.scroll_slot_cached(node);
    if context.mode.is_full() || cached == 0 {
        let index = u32::try_from(context.scroll_slots.len()).unwrap_or(u32::MAX);
        context.scroll_slots.push(state);
        context.scroll_slot_nodes.push(node);
        context.tree.set_scroll_slot(node, index);
        return index;
    }
    let slot = cached as usize;
    match slot.checked_sub(1) {
        Some(parallel) if parallel < context.scroll_slot_nodes.len() => {
            context.scroll_slot_nodes[parallel] = node;
        }
        _ => {
            let index = u32::try_from(context.scroll_slots.len()).unwrap_or(u32::MAX);
            context.scroll_slots.push(state);
            context.scroll_slot_nodes.push(node);
            context.tree.set_scroll_slot(node, index);
            return index;
        }
    }
    if let Some(entry) = context.scroll_slots.get_mut(slot) {
        entry.viewport = viewport;
        entry.parent = parent;
    }
    slot as u32
}

fn hide_subtree(
    context: &mut PaintContext<'_>,
    node: NodeId,
    clip: &ClipContext,
    total: LogicalPoint,
) {
    let Some((children, child_offset)) = hide_node_content(context, node, clip, total) else {
        return;
    };
    for child in children {
        hide_subtree(context, child, clip, child_offset);
    }
}

fn hide_node_content(
    context: &mut PaintContext<'_>,
    node: NodeId,
    clip: &ClipContext,
    total: LogicalPoint,
) -> Option<(SmallVec<[NodeId; 4]>, LogicalPoint)> {
    let previous_content = painted_content(context.tree, node, context.scale);
    let previous_extent = context.tree.painted_extent(node);
    let (children, damage_rect, child_offset, screen_bounds) = {
        let target = context.tree.get(node).ok()?;
        let children: SmallVec<[NodeId; 4]> = context.tree.children_ids(node).collect();
        let mut damage_rect = target
            .damage()
            .union(target.layout().bounds)
            .union(previous_content.content);
        if let NodeKind::Geometry(id) = *target.kind()
            && let Some(snapshot) = context.geometry.snapshot_arc(id)
        {
            damage_rect = damage_rect.union(snapshot.bounds());
        }
        let screen_bounds = matches!(target.kind(), NodeKind::Canvas(_) | NodeKind::Geometry(_))
            .then(|| target.layout().bounds.translate(negate(total)));
        let damage_rect = damage_rect.translate(negate(total));
        let child_offset = total
            + context
                .tree
                .scroll_slot(node)
                .map_or(LogicalPoint::ZERO, |slot| slot.offset);
        (children, damage_rect, child_offset, screen_bounds)
    };
    let chunk_ids: SmallVec<[ChunkId; 2]> = (0..context.tree.chunk_count(node))
        .filter_map(|index| context.tree.chunk_at(node, index))
        .collect();
    if context.mode.is_full()
        && let Some(render) = context.tree.render_slots.get_mut(node.index() as usize)
    {
        render.order_pos = u32::try_from(context.order.len()).unwrap_or(u32::MAX);
    }
    for chunk in chunk_ids {
        if context.mode.is_full() {
            context.order.push(chunk);
        }
        let had_primitives = context
            .tree
            .chunks
            .chunk_primitives(chunk)
            .is_some_and(|primitives| !primitives.is_empty());
        if had_primitives {
            context.chunks_cleared += 1;
            context.rebuilt += 1;
            context.tree.chunks.update_payload(
                chunk,
                Arc::from([]),
                0,
                LogicalRect::default(),
                LogicalRect::default(),
            );
            #[cfg(feature = "test-support")]
            context.log.chunks.push(ChunkPaintEntry {
                chunk,
                node,
                outcome: ChunkOutcome::Cleared,
                primitives: 0,
            });
        }
    }
    context.tree.set_reusable(node);
    context.tree.clear_paint(node);
    context.tree.set_painted_extent(node, None);
    context.tree.set_chunk_origin(node, None);
    if let Some(bounds) = screen_bounds {
        context.tree.set_baked_screen_bounds(node, bounds);
    }
    if let Some(extent) = previous_extent {
        extent.push_damage(context.damage, negate(total), clip.covering);
    }
    context
        .damage
        .push_logical(damage_rect, physical_px(1.0), clip.covering);
    push_painted_shadow(context, &previous_content, total, clip.covering);
    if !previous_content.screen.is_empty() {
        context
            .damage
            .push_logical(previous_content.screen, physical_px(1.0), clip.covering);
    }
    Some((children, child_offset))
}

fn rebuild_chunk(
    context: &mut PaintContext<'_>,
    node: NodeId,
    clip: &ClipContext,
    total: LogicalPoint,
    slot: u32,
    slot_offset: LogicalPoint,
    alpha: f32,
    chain: ChainId,
    popup_scale: Option<PopupScale>,
    effect: u32,
    composite_transform: bool,
) -> Result<(), EngineError> {
    let existing = context.tree.chunk_of(node);
    let group_open = !context.group_stack.is_empty();
    let previous_chunk = if group_open {
        existing.and_then(|id| {
            context.tree.chunks.get(id).map(|chunk| {
                let visual = context
                    .tree
                    .chains()
                    .chain_value(chunk.chain)
                    .copied()
                    .unwrap_or(crate::render::chain::Chain::IDENTITY);
                (
                    (visual.transform, visual.clip, visual.scroll),
                    chunk.baked_alpha.to_bits(),
                    std::sync::Arc::clone(&chunk.payload),
                )
            })
        })
    } else {
        None
    };
    #[cfg(feature = "test-support")]
    let created = existing.is_none();
    let previous_extent = context.tree.painted_extent(node);
    let (full_scan_kind, has_shadows) = context.tree.get(node).map_or((true, true), |target| {
        (
            matches!(target.kind(), NodeKind::Canvas(_) | NodeKind::Geometry(_)),
            target
                .paint_spec()
                .is_some_and(|spec| !spec.shadows.is_empty()),
        )
    });
    let previous_content = if full_scan_kind || has_shadows || context.tree.chunk_count(node) > 1 {
        painted_content(context.tree, node, context.scale)
    } else {
        PaintedContent {
            content: previous_extent
                .map_or_else(LogicalRect::default, PaintedExtent::layout_bounds),
            screen: LogicalRect::default(),
            shadow: None,
        }
    };
    if let Some(extent) = previous_extent {
        extent.push_damage(context.damage, negate(total), clip.covering);
    }
    let bake = offset_between(total, slot_offset);
    let external_candidate = matches!(
        context.tree.get(node).map(|target| target.kind()),
        Ok(NodeKind::Box | NodeKind::Image(_))
    ) && chain == ChainId::NONE
        && popup_scale.is_none();

    let (
        bounds,
        content_offset,
        patch,
        spec,
        content,
        node_damage,
        focused,
        geometry_transform,
        needs_screen_bake,
        needs_foreground,
        origin,
    ) = {
        let Ok(target) = context.tree.get(node) else {
            return Ok(());
        };
        let origin = target.layout().bounds.origin;
        let needs_foreground = match target.kind() {
            NodeKind::Text(_) => true,
            NodeKind::Image(content) => {
                content.tint() == crate::node::image::ImageTint::FollowForeground
            }
            _ => false,
        };
        let content = match target.kind() {
            NodeKind::Box => Content::Box,
            NodeKind::Text(_) => {
                Content::Text(context.tree.text_slot(node).is_some_and(|slot| slot.laid()))
            }
            NodeKind::Canvas(canvas) => Content::Canvas(Arc::clone(canvas)),
            NodeKind::Image(content) => Content::Image((**content).clone()),
            NodeKind::Geometry(_) => Content::Box,
        };
        let emit_bake = if external_candidate { origin } else { bake };
        let animated = if composite_transform {
            LogicalPoint::ZERO
        } else {
            context.tree.animated_translate_at(node.index() as usize)
        };
        let emit_bounds = if external_candidate {
            target.layout().bounds
        } else {
            target.layout().bounds.translate(animated)
        };
        let bounds = emit_bounds.translate(negate(emit_bake));
        let patch = target.style_patch().clone();
        let spec = target.paint_spec().cloned();
        let node_damage = target.damage().union(previous_content.content);
        let content_offset = context.tree.content_offset(node);
        let focused = context.focus.visible && context.focus_host == Some(node);
        let geometry_transform = crate::math::Transform::IDENTITY;
        let needs_screen_bake = matches!(target.kind(), NodeKind::Canvas(_));
        (
            bounds,
            content_offset,
            patch,
            spec,
            content,
            node_damage,
            focused,
            geometry_transform,
            needs_screen_bake,
            needs_foreground,
            origin,
        )
    };

    let foreground = needs_foreground
        .then(|| context.tree.effective_foreground(node))
        .flatten();

    let animated_scale = if composite_transform {
        Vec2::ONE
    } else {
        context.tree.animated_scale_at(node.index() as usize)
    };
    let bake_scale = (!external_candidate && animated_scale != Vec2::ONE).then(|| PopupScale {
        factor: animated_scale.x,
        pivot: LogicalPoint::new(origin.x - bake.x, origin.y - bake.y),
    });
    let chunk_scale = match (
        popup_scale.map(|scale| PopupScale {
            factor: scale.factor,
            pivot: LogicalPoint::new(
                scale.pivot.x + negate(slot_offset).x,
                scale.pivot.y + negate(slot_offset).y,
            ),
        }),
        bake_scale,
    ) {
        (Some(outer), Some(inner)) => Some(outer.then(inner)),
        (outer, None) => outer,
        (None, Some(inner)) => Some(inner),
    };
    let (damage_shift, layout_extent_shift) = if external_candidate {
        (origin - total, origin)
    } else {
        (negate(slot_offset), total + negate(slot_offset))
    };

    context.chunk_scratch.clear();
    let mut emitter = PrimitiveEmitter {
        node,
        bounds,
        content_offset,
        patch,
        foreground,
        spec,
        scale: context.scale,
        clip: clip.covering,
        content,
        emitted: 0,
        node_damage,
        offset: total,
        damage_shift,
        focused,
        geometry_emit: geometry_transform,
        opacity: alpha,
        painted: LogicalRect::default(),
        layout_extent_shift,
        popup_scale: chunk_scale,
    };
    emitter.emit(context);
    let painted_extent = emitter.painted_extent();
    let painted = emitter.painted;
    push_painted_shadow(context, &previous_content, total, clip.covering);

    if !previous_content.screen.is_empty() {
        context
            .damage
            .push_logical(previous_content.screen, physical_px(1.0), clip.covering);
    }

    let external = external_candidate && chunk_is_quad_image(&context.chunk_scratch);
    if external_candidate && !external {
        let delta = offset_between(origin, bake);
        for primitive in &mut context.chunk_scratch {
            shift_primitive(primitive, delta);
        }
    }
    if external_candidate && !external && animated_scale != Vec2::ONE {
        let scale = PopupScale {
            factor: animated_scale.x,
            pivot: LogicalPoint::new(origin.x - bake.x, origin.y - bake.y),
        };
        context.chunk_scratch = std::mem::take(&mut context.chunk_scratch)
            .into_iter()
            .map(|primitive| scale.primitive(primitive))
            .collect();
    }

    let primitives = context.chunk_scratch.len();
    let has_glyphs = context
        .chunk_scratch
        .iter()
        .any(|primitive| matches!(primitive, Primitive::GlyphRun(_)));
    context.tree.set_reusable(node);
    let emit_bake = if external {
        context.tree.set_chunk_origin(node, Some(origin));
        context.tree.set_chunk_offset(node, origin);
        origin
    } else {
        context.tree.set_chunk_origin(node, None);
        context.tree.set_chunk_offset(node, bake);
        bake
    };
    context.tree.set_paint_scale(
        node,
        popup_scale.map_or(1.0, |scale| scale.factor),
        popup_scale.map_or(LogicalPoint::ZERO, |scale| scale.pivot),
    );
    context.tree.clear_paint(node);
    context.tree.set_painted_extent(node, painted_extent);
    if let Some(slot) = context.tree.render_slots.get_mut(node.index() as usize) {
        slot.bounds_local = bounds;
    }
    if needs_screen_bake {
        context.tree.set_baked_screen_bounds(node, bounds);
    }

    if group_open {
        let current_visual = context
            .tree
            .chains()
            .chain_value(chain)
            .copied()
            .unwrap_or(crate::render::chain::Chain::IDENTITY);
        let current_visual = (
            current_visual.transform,
            current_visual.clip,
            current_visual.scroll,
        );
        let content_changed = previous_chunk.as_ref().is_none_or(
            |(previous_visual, previous_alpha, previous_payload)| {
                *previous_visual != current_visual
                    || *previous_alpha != alpha.to_bits()
                    || previous_payload.as_ref() != context.chunk_scratch.as_slice()
            },
        );
        if content_changed {
            mark_group_content_changed(context);
        }
    }
    let mut chunk = existing;
    if primitives == 0 {
        context.chunks_cleared += 1;
        if let Some(existing) = existing {
            let already_empty = context
                .tree
                .chunks
                .chunk_primitives(existing)
                .is_some_and(<[Primitive]>::is_empty);
            if !already_empty {
                let payload: Arc<[Primitive]> = Arc::from(context.chunk_scratch.as_slice());
                context
                    .tree
                    .chunks
                    .update_payload(existing, payload, slot, bounds, painted);
            }
            if context.mode.is_full() {
                context.order.push(existing);
            }
        }
        if !emitter.node_damage.is_empty() {
            context.rebuilt += 1;
        }
    } else {
        let payload: Arc<[Primitive]> = Arc::from(context.chunk_scratch.as_slice());
        let id = match existing {
            Some(chunk) => {
                context
                    .tree
                    .chunks
                    .update_payload(chunk, payload, slot, bounds, painted);
                chunk
            }
            None => {
                let id = context
                    .tree
                    .chunks
                    .alloc_payload(payload, slot, bounds, painted);
                context.tree.set_chunk_head(node, id);
                context.chunks_created += 1;
                id
            }
        };
        chunk = Some(id);
        context.rebuilt += 1;
        if context.mode.is_full() {
            context.order.push(id);
        }
    }

    if let Some(id) = chunk
        && context.tree.chunks.get(id).is_some()
    {
        if external {
            let animated = if composite_transform {
                LogicalPoint::ZERO
            } else {
                context.tree.animated_translate_at(node.index() as usize)
            };
            let translate = LogicalPoint::new(
                origin.x - bake.x + animated.x,
                origin.y - bake.y + animated.y,
            );
            let index = match context.tree.chunks.chunk_translate(id) {
                crate::paint::scene::CHUNK_TRANSLATE_NONE => {
                    context.tree.chains_mut().alloc_translate(translate).index()
                }
                index => {
                    context.tree.chains_mut().set_translate_at(index, translate);
                    index
                }
            };
            context.tree.chains_mut().set_translate_base_at(
                index,
                LogicalPoint::new(origin.x - bake.x, origin.y - bake.y),
            );
            context.tree.chunks.set_chunk_translate(id, index);
            context
                .tree
                .chains_mut()
                .set_scale_at(index, animated_scale);
        } else {
            let index = context.tree.chunks.chunk_translate(id);
            if index != crate::paint::scene::CHUNK_TRANSLATE_NONE {
                context.tree.chains_mut().release_translate_at(index);
                context
                    .tree
                    .chunks
                    .set_chunk_translate(id, crate::paint::scene::CHUNK_TRANSLATE_NONE);
            }
        }
        let flags = (if needs_screen_bake {
            crate::paint::scene::CHUNK_FLAG_SCREEN_BAKED
        } else {
            0
        }) | (if has_glyphs {
            crate::paint::scene::CHUNK_FLAG_HAS_GLYPHS
        } else {
            0
        });
        context.tree.chunks.set_flags(id, flags);
        context.tree.chunks.set_chain(id, chain);
        context.tree.chunks.set_bake(id, emit_bake);
        set_chunk_effect(context, id, effect);
        context
            .tree
            .chunks
            .set_structure_epoch(id, context.tree.structure_epoch());
        context.tree.chunks.set_baked_alpha(id, alpha);
        if let Ok(target) = context.tree.get(node) {
            context
                .tree
                .chunks
                .set_canvas_generation(id, target.canvas_generation());
        }
        let glyph_epoch = context.atlases.map_or(0, |atlases| atlases.mono_epoch);
        context.tree.chunks.set_glyph_atlas_epoch(id, glyph_epoch);
    }

    #[cfg(feature = "test-support")]
    if primitives == 0 || chunk.is_some() {
        context.log.chunks.push(ChunkPaintEntry {
            chunk: chunk.unwrap_or(ChunkId::NONE),
            node,
            outcome: if primitives == 0 {
                ChunkOutcome::Cleared
            } else if created {
                ChunkOutcome::Allocated
            } else {
                ChunkOutcome::Rebuilt
            },
            primitives,
        });
    }
    Ok(())
}

struct GeometryNodeState {
    bounds: LogicalRect,
    content_offset: LogicalPoint,
    patch: StylePatch,
    spec: Option<PaintSpec>,
    node_damage: LogicalRect,
    focused: bool,
    geometry_transform: crate::math::Transform,
    geometry_emit: crate::math::Transform,
    bake: LogicalPoint,
}

fn geometry_node_state(
    context: &PaintContext<'_>,
    node: NodeId,
    total: LogicalPoint,
    node_slot_offset: LogicalPoint,
) -> Option<GeometryNodeState> {
    let Ok(target) = context.tree.get(node) else {
        return None;
    };
    let bake = offset_between(total, node_slot_offset);
    let bounds = target.layout().bounds.translate(negate(bake));
    let patch = target.style_patch().clone();
    let spec = target.paint_spec().cloned();
    let node_damage = target.damage();
    let content_offset = context.tree.content_offset(node);
    let focused = context.focus.visible && context.focus_host == Some(node);
    let geometry_transform = context.tree.geometry_transform(node);
    let geometry_emit = crate::math::Transform::translate(
        crate::math::LogicalPx::new(-bake.x.value()),
        crate::math::LogicalPx::new(-bake.y.value()),
    )
    .then(geometry_transform);
    Some(GeometryNodeState {
        bounds,
        content_offset,
        patch,
        spec,
        node_damage,
        focused,
        geometry_transform,
        geometry_emit,
        bake,
    })
}

fn geometry_chunk_local_bounds(
    snapshot: Option<&std::sync::Arc<crate::paint::geometry::GeometrySnapshot>>,
    chunk: usize,
) -> Option<LogicalRect> {
    let snapshot = snapshot?;
    Some(match snapshot.chunk(chunk as u32) {
        Some(meta) if !meta.bounds.is_empty() => meta.bounds,
        Some(_) => snapshot.bounds(),
        None => LogicalRect::default(),
    })
}

fn geometry_chunk_draw_range(
    snapshot: Option<&std::sync::Arc<crate::paint::geometry::GeometrySnapshot>>,
    chunk: usize,
) -> std::ops::Range<u32> {
    let Some(snapshot) = snapshot else {
        return 0..0;
    };
    let Some(meta) = snapshot.chunk(chunk as u32) else {
        return 0..0;
    };
    crate::paint::geometry::chunk_draw_range(
        snapshot.topology(),
        snapshot.index_count(),
        meta,
        crate::paint::geometry::FULL_INDEX_RANGE,
    )
    .unwrap_or_default()
}

fn clear_geometry_chunks(
    context: &mut PaintContext<'_>,
    node: NodeId,
    old_chunks: usize,
    total: LogicalPoint,
    clip: &ClipContext,
    node_damage: &LogicalRect,
    geometry_transform: crate::math::Transform,
    bake: LogicalPoint,
) {
    if let Some(extent) = context.tree.painted_extent(node) {
        extent.push_damage(context.damage, negate(total), clip.covering);
    }
    context.tree.set_painted_extent(node, None);
    for chunk in 0..old_chunks {
        let Some(previous) = context.baked_scratch.get(chunk).copied() else {
            continue;
        };
        let damage = geometry_chunk_damage(geometry_transform, previous.bounds, total);
        if !damage.is_empty() {
            context
                .damage
                .push_logical(damage, physical_px(1.0), clip.covering);
        }
    }
    let ids: SmallVec<[ChunkId; 4]> = (0..old_chunks)
        .filter_map(|index| context.tree.chunk_at(node, index))
        .collect();
    for id in ids {
        context.release_chunk(node, id, true);
        #[cfg(feature = "test-support")]
        context.log.chunks.push(ChunkPaintEntry {
            chunk: id,
            node,
            outcome: ChunkOutcome::Cleared,
            primitives: 0,
        });
    }
    context.tree.clear_render_slot(node);
    context.tree.resize_baked_geometry_chunks(node, 0);
    if !node_damage.is_empty() {
        context.damage.push_logical(
            node_damage.translate(negate(total)),
            physical_px(1.0),
            clip.covering,
        );
        context.rebuilt += 1;
    }
    context.tree.set_reusable(node);
    context.tree.set_chunk_offset(node, bake);
    context.tree.clear_paint(node);
}

fn paint_geometry_node(
    context: &mut PaintContext<'_>,
    node: NodeId,
    reusable: bool,
    geometry_id: crate::paint::geometry::GeometryId,
    clip: &ClipContext,
    total: LogicalPoint,
    alpha: f32,
    chain: ChainId,
    popup_scale: Option<PopupScale>,
) -> Result<(), EngineError> {
    let snapshot = context.geometry.snapshot_arc(geometry_id);
    let desired = snapshot
        .as_ref()
        .map_or(1, |snapshot| snapshot.chunks().len().max(1));
    let Some(node_state) = geometry_node_state(context, node, total, LogicalPoint::ZERO) else {
        return Ok(());
    };
    let GeometryNodeState {
        bounds,
        content_offset,
        patch,
        spec,
        node_damage,
        focused,
        geometry_transform,
        geometry_emit,
        bake,
    } = node_state;
    let node_damage = if reusable {
        node_damage
    } else {
        let painted = painted_content(context.tree, node, context.scale);
        push_painted_shadow(context, &painted, total, clip.covering);
        node_damage.union(painted.content)
    };
    let visible = patch.visible.unwrap_or(true);
    let foreground = context.tree.effective_foreground(node);
    let old_chunks = context.tree.chunk_count(node);
    let previous_extent = context.tree.painted_extent(node);
    context.baked_scratch.clear();
    if let Some(baked) = context.tree.baked_geometry_chunks(node) {
        context.baked_scratch.extend(baked.iter().copied());
    }
    if !visible || bounds.is_empty() {
        if old_chunks > 0 {
            mark_group_content_changed(context);
        }
        clear_geometry_chunks(
            context,
            node,
            old_chunks,
            total,
            clip,
            &node_damage,
            geometry_transform,
            bake,
        );
        context.tree.set_paint_scale(
            node,
            popup_scale.map_or(1.0, |scale| scale.factor),
            popup_scale.map_or(LogicalPoint::ZERO, |scale| scale.pivot),
        );
        context.tree.set_baked_screen_bounds(node, bounds);
        return Ok(());
    }
    context.rebuild_scratch.clear();
    for chunk in 0..desired {
        let chunk_missing = context.tree.chunk_at(node, chunk).is_none();
        let revision = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.chunk(chunk as u32))
            .map_or(0, |meta| meta.revision);
        let baked_matches = context
            .baked_scratch
            .get(chunk)
            .is_some_and(|baked| baked.revision == revision);
        context
            .rebuild_scratch
            .push(!reusable || chunk_missing || !baked_matches);
    }
    context.tree.resize_baked_geometry_chunks(node, desired);
    let mut painted = LogicalRect::default();
    for chunk in 0..desired {
        let existing = context.tree.chunk_at(node, chunk);
        if !context.rebuild_scratch[chunk] {
            if context.mode.is_full()
                && let Some(id) = existing
            {
                context.order.push(id);
            }
            #[cfg(feature = "test-support")]
            if let Some(id) = existing {
                let primitives = context
                    .tree
                    .chunks
                    .chunk_primitives(id)
                    .map_or(0, <[Primitive]>::len);
                context.log.chunks.push(ChunkPaintEntry {
                    chunk: id,
                    node,
                    outcome: ChunkOutcome::Reused,
                    primitives,
                });
            }
            continue;
        }
        let previous = context.baked_scratch.get(chunk).copied();
        context.chunk_scratch.clear();
        let mut emitter = PrimitiveEmitter {
            node,
            bounds,
            content_offset,
            patch: patch.clone(),
            foreground,
            spec: spec.clone(),
            scale: context.scale,
            clip: clip.covering,
            content: Content::Box,
            emitted: 0,
            node_damage: if chunk == 0 {
                node_damage
            } else {
                LogicalRect::default()
            },
            offset: total,
            damage_shift: negate(LogicalPoint::ZERO),
            focused: chunk == 0 && focused,
            geometry_emit,
            opacity: alpha,
            painted: LogicalRect::default(),
            layout_extent_shift: total,
            popup_scale,
        };
        if chunk == 0 {
            emitter.emit_decorations(context, alpha);
        }
        emitter.emit_geometry_chunk(
            context,
            geometry_id,
            geometry_chunk_draw_range(snapshot.as_ref(), chunk),
            alpha,
        );
        if chunk == 0 {
            emitter.emit_focus_ring(context, alpha);
            emitter.emit_node_damage(context);
            painted = emitter.painted;
        }
        let chunk_bounds = geometry_chunk_local_bounds(snapshot.as_ref(), chunk).unwrap_or(bounds);
        let geometry_extent =
            geometry_chunk_damage(geometry_transform, chunk_bounds, LogicalPoint::ZERO);
        let painted_bounds = geometry_extent.union(if chunk == 0 {
            emitter.painted
        } else {
            LogicalRect::default()
        });
        let payload: Arc<[Primitive]> = Arc::from(context.chunk_scratch.as_slice());
        let id = match existing {
            Some(id) => {
                context
                    .tree
                    .chunks
                    .update_payload(id, payload, 0, chunk_bounds, painted_bounds);
                id
            }
            None => {
                let id =
                    context
                        .tree
                        .chunks
                        .alloc_payload(payload, 0, chunk_bounds, painted_bounds);
                context.tree.append_chunk(node, id);
                id
            }
        };
        context
            .tree
            .chunks
            .set_chunk_geometry(id, Some((geometry_id, chunk as u32)));
        context.tree.chunks.set_chain(id, chain);
        context.tree.chunks.set_bake(id, bake);
        context.tree.chunks.set_baked_alpha(id, alpha);
        context
            .tree
            .chunks
            .set_flags(id, crate::paint::scene::CHUNK_FLAG_SCREEN_BAKED);
        let effect = context.tree.chains().chain_effect_index(chain);
        set_chunk_effect(context, id, effect);
        context
            .tree
            .chunks
            .set_structure_epoch(id, context.tree.structure_epoch());
        if context.mode.is_full() {
            context.order.push(id);
        }
        let mut damage = match (
            &snapshot,
            geometry_chunk_local_bounds(snapshot.as_ref(), chunk),
        ) {
            (None, _) => bounds,
            (Some(_), Some(new_bounds)) => {
                geometry_chunk_damage(geometry_transform, new_bounds, total)
            }
            (Some(_), None) => LogicalRect::default(),
        };
        if let Some(previous) = previous {
            damage = damage.union(geometry_chunk_damage(
                geometry_transform,
                previous.bounds,
                total,
            ));
        }
        if !damage.is_empty() {
            context
                .damage
                .push_logical(damage, physical_px(1.0), clip.covering);
        }
        let revision = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.chunk(chunk as u32))
            .map_or(0, |meta| meta.revision);
        let baked_bounds =
            geometry_chunk_local_bounds(snapshot.as_ref(), chunk).unwrap_or_default();
        context.tree.set_baked_geometry_chunk(
            node,
            chunk,
            BakedGeometryChunk {
                revision,
                bounds: baked_bounds,
            },
        );
        context.rebuilt += 1;
        #[cfg(feature = "test-support")]
        context.log.chunks.push(ChunkPaintEntry {
            chunk: id,
            node,
            outcome: if previous.is_some() {
                ChunkOutcome::Rebuilt
            } else {
                ChunkOutcome::Allocated
            },
            primitives: context.chunk_scratch.len(),
        });
    }
    for chunk in desired..old_chunks {
        let Some(id) = context.tree.chunk_at(node, chunk) else {
            continue;
        };
        if let Some(previous) = context.baked_scratch.get(chunk) {
            let damage = geometry_chunk_damage(geometry_transform, previous.bounds, total);
            if !damage.is_empty() {
                context
                    .damage
                    .push_logical(damage, physical_px(1.0), clip.covering);
            }
        }
        context.release_chunk(node, id, true);
        context.rebuilt += 1;
    }
    context.tree.resize_baked_geometry_chunks(node, desired);
    if desired != old_chunks || context.rebuild_scratch.iter().any(|rebuilt| *rebuilt) {
        mark_group_content_changed(context);
    }
    let chunk_zero_rebuilt = context.rebuild_scratch.first().copied().unwrap_or(false);
    if context.rebuild_scratch.iter().any(|rebuilt| *rebuilt) || desired != old_chunks {
        let mut extent = bounds.translate(total).union(painted);
        for chunk in 0..desired {
            extent = extent.union(geometry_chunk_damage(
                geometry_transform,
                geometry_chunk_local_bounds(snapshot.as_ref(), chunk).unwrap_or_default(),
                LogicalPoint::ZERO,
            ));
        }
        if !chunk_zero_rebuilt && let Some(previous) = previous_extent {
            extent = extent.union(previous.layout_bounds());
        }
        context
            .tree
            .set_painted_extent(node, PaintedExtent::new(extent));
    }
    context.tree.set_reusable(node);
    context.tree.set_chunk_offset(node, bake);
    context.tree.set_paint_scale(
        node,
        popup_scale.map_or(1.0, |scale| scale.factor),
        popup_scale.map_or(LogicalPoint::ZERO, |scale| scale.pivot),
    );
    context.tree.clear_paint(node);
    context.tree.set_baked_screen_bounds(node, bounds);
    if let Some(slot) = context.tree.render_slots.get_mut(node.index() as usize) {
        slot.bounds_local = bounds;
    }
    Ok(())
}

fn geometry_chunk_damage(
    transform: crate::math::Transform,
    chunk_bounds: LogicalRect,
    total: LogicalPoint,
) -> LogicalRect {
    if chunk_bounds.is_empty() {
        return LogicalRect::default();
    }
    let aabb = transformed_chunk_aabb(transform, chunk_bounds);
    LogicalRect::new(
        px(aabb[0] - total.x.value()),
        px(aabb[1] - total.y.value()),
        px((aabb[2] - aabb[0]).max(0.0)),
        px((aabb[3] - aabb[1]).max(0.0)),
    )
}

fn transformed_chunk_aabb(transform: crate::math::Transform, bounds: LogicalRect) -> [f32; 4] {
    let far = LogicalPoint::new(
        bounds.origin.x + bounds.size.width,
        bounds.origin.y + bounds.size.height,
    );
    let corners = [
        transform.apply(bounds.origin),
        transform.apply(LogicalPoint::new(far.x, bounds.origin.y)),
        transform.apply(LogicalPoint::new(bounds.origin.x, far.y)),
        transform.apply(far),
    ];
    if !corners
        .iter()
        .all(|point| point.x.is_finite() && point.y.is_finite())
    {
        return [1.0, 1.0, -1.0, -1.0];
    }
    let mut aabb = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for point in corners {
        aabb = [
            aabb[0].min(point.x.value()),
            aabb[1].min(point.y.value()),
            aabb[2].max(point.x.value()),
            aabb[3].max(point.y.value()),
        ];
    }
    aabb
}

struct PrimitiveEmitter {
    node: NodeId,
    bounds: LogicalRect,
    content_offset: LogicalPoint,
    patch: StylePatch,
    foreground: Option<Color>,
    spec: Option<PaintSpec>,
    scale: DevicePixelRatio,
    clip: Option<DeviceRect>,
    content: Content,
    emitted: usize,
    node_damage: LogicalRect,
    offset: LogicalPoint,
    damage_shift: LogicalPoint,
    focused: bool,
    geometry_emit: crate::math::Transform,
    opacity: f32,
    painted: LogicalRect,
    layout_extent_shift: LogicalPoint,
    popup_scale: Option<PopupScale>,
}

struct EditDecorations {
    selection: Vec<LogicalRect>,
    underlines: Vec<LogicalRect>,
    caret: Option<LogicalRect>,
    placeholder: Option<Rc<ShapedLine>>,
    selection_color: Color,
    composition_color: Color,
    caret_color: Color,
    placeholder_fill: Color,
}

fn text_decorations(tree: &NodeTree, node: NodeId) -> Option<EditDecorations> {
    let editable = tree.editable(node)?;
    let slot = tree.text_slot(node)?;
    let block = slot.block()?;
    if block.text() != editable.display_text() {
        return None;
    }
    let selection = editable.selection();
    let selection_rects = if selection.is_collapsed() {
        Vec::new()
    } else {
        block.selection_rects(selection.range().start, selection.range().end)
    };
    let caret = (editable.focused() && editable.caret_visible())
        .then(|| tree.text_caret_rect(node, selection.focus().byte).ok())
        .flatten();
    let mut underlines = Vec::new();
    if let Some(ranges) = editable.composition_ranges() {
        let font_size = slot.explicit_style().size;
        for (index, range) in ranges.iter().enumerate() {
            let thickness = if index % 2 == 0 { px(1.0) } else { px(1.5) };
            underlines.extend(block.composition_underline_rects(
                range.clone(),
                font_size,
                thickness,
            ));
        }
    }
    let placeholder = editable.visible_placeholder_line().cloned();
    Some(EditDecorations {
        selection: selection_rects,
        underlines,
        caret,
        placeholder,
        selection_color: editable.spec().selection_color,
        composition_color: editable.spec().composition_color,
        caret_color: editable.spec().caret_color,
        placeholder_fill: editable
            .spec()
            .placeholder_color
            .unwrap_or(Color::TRANSPARENT),
    })
}

fn negate(offset: LogicalPoint) -> LogicalPoint {
    LogicalPoint::new(-offset.x, -offset.y)
}

#[derive(Default)]
struct PaintedContent {
    content: LogicalRect,
    screen: LogicalRect,
    shadow: Option<(LogicalRect, PhysicalPx)>,
}

fn painted_content(tree: &NodeTree, node: NodeId, scale: DevicePixelRatio) -> PaintedContent {
    let mut content = LogicalRect::default();
    let mut screen = LogicalRect::default();
    let mut shadow_spill: Option<(LogicalRect, PhysicalPx)> = None;
    for index in 0..tree.chunk_count(node) {
        let Some(chunk) = tree.chunk_at(node, index) else {
            continue;
        };
        let Some(primitives) = tree.chunks.chunk_primitives(chunk) else {
            continue;
        };
        for primitive in primitives {
            match primitive {
                Primitive::GlyphRun(run) => {
                    for glyph in &run.glyphs {
                        content = content
                            .union(LogicalRect::from_origin_size(glyph.position, glyph.size));
                    }
                }
                Primitive::Canvas(draw) => {
                    screen = screen.union(draw.bounds().translate(draw.offset));
                }
                Primitive::Image(image) => content = content.union(image.bounds),
                Primitive::Quad(quad) => content = content.union(quad.bounds),
                Primitive::Shadow(shadow) => {
                    let blur = scale.to_physical(shadow.blur.max(LogicalPx::ZERO));
                    let sigma = (blur.value() * crate::paint::instance::SHADOW_SIGMA_SCALE)
                        .max(crate::paint::instance::SHADOW_SIGMA_MIN);
                    let pad =
                        PhysicalPx::new(crate::paint::instance::SHADOW_PAD_SIGMAS * sigma + 1.0);
                    let rect = shadow.rect.translate(shadow.offset);
                    shadow_spill = Some(match shadow_spill {
                        Some((previous, previous_pad)) => {
                            (previous.union(rect), previous_pad.max(pad))
                        }
                        None => (rect, pad),
                    });
                }
                Primitive::Path(_) | Primitive::Geometry(_) | Primitive::Text(_) => {}
            }
        }
    }
    PaintedContent {
        content: content.translate(tree.chunk_offset(node)),
        screen,
        shadow: shadow_spill.map(|(rect, pad)| (rect.translate(tree.chunk_offset(node)), pad)),
    }
}

fn push_painted_shadow(
    context: &mut PaintContext<'_>,
    painted: &PaintedContent,
    total: LogicalPoint,
    clip: Option<DeviceRect>,
) {
    if let Some((rect, pad)) = painted.shadow {
        context
            .damage
            .push_logical(rect.translate(negate(total)), pad, clip);
    }
}

fn canvas_content_extent(
    canvas: &crate::paint::canvas::Canvas,
    scale: DevicePixelRatio,
    geometry: &crate::paint::geometry_store::GeometryStore,
) -> LogicalRect {
    let mut extent = LogicalRect::default();
    for primitive in canvas.primitives() {
        match primitive {
            Primitive::Canvas(inner) => {
                let inner_extent =
                    canvas_content_extent(&inner.canvas, scale, geometry).translate(inner.offset);
                extent = extent.union(inner_extent);
            }
            _ => {
                let bounds = primitive_extent(primitive, scale, geometry);
                extent = extent.union(bounds);
            }
        }
    }
    extent
}

fn primitive_extent(
    primitive: &Primitive,
    scale: DevicePixelRatio,
    geometry: &crate::paint::geometry_store::GeometryStore,
) -> LogicalRect {
    match primitive {
        Primitive::Quad(quad) => quad.bounds,
        Primitive::Shadow(shadow) => {
            let blur = scale.to_physical(shadow.blur.max(LogicalPx::ZERO));
            let sigma = (blur.value() * crate::paint::instance::SHADOW_SIGMA_SCALE)
                .max(crate::paint::instance::SHADOW_SIGMA_MIN);
            let pad = PhysicalPx::new(crate::paint::instance::SHADOW_PAD_SIGMAS * sigma + 1.0);
            shadow
                .rect
                .translate(shadow.offset)
                .outset(scale.to_logical(pad))
        }
        Primitive::Image(image) => image.bounds,
        Primitive::GlyphRun(run) => {
            let mut bounds = LogicalRect::default();
            for glyph in &run.glyphs {
                bounds = bounds.union(LogicalRect::from_origin_size(glyph.position, glyph.size));
            }
            bounds
        }
        Primitive::Path(path) => path.bounds,
        Primitive::Geometry(draw) => geometry_draw_extent(draw, geometry),
        Primitive::Canvas(draw) => canvas_content_extent(&draw.canvas, scale, geometry)
            .union(draw.canvas.bounds())
            .translate(draw.offset),
        Primitive::Text(_) => LogicalRect::default(),
    }
}

fn geometry_draw_extent(
    draw: &GeometryDraw,
    geometry: &crate::paint::geometry_store::GeometryStore,
) -> LogicalRect {
    let Some(snapshot) = geometry.snapshot_arc(draw.id) else {
        return LogicalRect::default();
    };
    let local = geometry_drawn_bounds(&snapshot, &draw.range);
    if local.is_empty() {
        return LogicalRect::default();
    }
    let aabb = transformed_chunk_aabb(draw.transform, local);
    if aabb[2] < aabb[0] || aabb[3] < aabb[1] {
        return LogicalRect::default();
    }
    LogicalRect::new(
        px(aabb[0]),
        px(aabb[1]),
        px(aabb[2] - aabb[0]),
        px(aabb[3] - aabb[1]),
    )
}

fn geometry_drawn_bounds(
    snapshot: &crate::paint::geometry::GeometrySnapshot,
    range: &std::ops::Range<u32>,
) -> LogicalRect {
    let mut bounds = LogicalRect::default();
    for meta in snapshot.chunks() {
        if crate::paint::geometry::chunk_draw_range(
            snapshot.topology(),
            snapshot.index_count(),
            meta,
            range.clone(),
        )
        .is_none()
        {
            continue;
        }
        let local = if meta.bounds.is_empty() {
            snapshot.bounds()
        } else {
            meta.bounds
        };
        bounds = bounds.union(local);
    }
    bounds
}

impl PrimitiveEmitter {
    fn push(&mut self, context: &mut PaintContext<'_>, primitive: Primitive) {
        let primitive = match self.popup_scale {
            Some(scale) => scale.primitive(primitive),
            None => primitive,
        };
        note_group_op(context, self.offset, &primitive);
        context.chunk_scratch.push(primitive);
        self.emitted += 1;
    }

    fn note_painted(&mut self, chunk_bounds: LogicalRect) {
        if !chunk_bounds.is_empty() {
            self.painted = self
                .painted
                .union(chunk_bounds.translate(self.layout_extent_shift));
        }
    }

    fn note_shadow(&mut self, chunk_bounds: LogicalRect, pad: PhysicalPx) {
        self.note_painted(chunk_bounds.outset(self.scale.to_logical(pad)));
    }

    fn painted_extent(&self) -> Option<PaintedExtent> {
        PaintedExtent::new(self.painted)
    }

    fn push_damage(
        &mut self,
        context: &mut PaintContext<'_>,
        bounds: LogicalRect,
        aa_padding: PhysicalPx,
    ) {
        self.note_painted(bounds);
        context
            .damage
            .push_logical(bounds.translate(self.damage_shift), aa_padding, self.clip);
    }

    fn push_shadow_damage(
        &mut self,
        context: &mut PaintContext<'_>,
        bounds: LogicalRect,
        pad: PhysicalPx,
    ) {
        self.note_shadow(bounds, pad);
        context
            .damage
            .push_logical(bounds.translate(self.damage_shift), pad, self.clip);
    }

    fn emit(&mut self, context: &mut PaintContext<'_>) {
        let visible = self.patch.visible.unwrap_or(true);
        if !visible || self.bounds.is_empty() {
            self.emit_node_damage(context);
            return;
        }
        let opacity = self.opacity;
        self.emit_decorations(context, opacity);
        self.emit_content(context, opacity);
        self.emit_focus_ring(context, opacity);
        self.emit_node_damage(context);
    }

    fn emit_decorations(&mut self, context: &mut PaintContext<'_>, opacity: f32) {
        let spec = self.spec.clone().unwrap_or_default();
        let radii = spec.corner_radius;
        for shadow in spec.shadows.iter() {
            let color = shadow.color.with_opacity(opacity);
            if color.is_transparent() {
                continue;
            }
            let rect = self.bounds.outset(shadow.spread);
            let primitive = Shadow {
                rect,
                offset: shadow.offset,
                blur: shadow.blur.max(LogicalPx::ZERO),
                color,
                corner_radius: radii.map(|radius| (radius + shadow.spread).max(LogicalPx::ZERO)),
            };
            self.push(context, Primitive::Shadow(primitive));
            let blur = self.scale.to_physical(primitive.blur.max(LogicalPx::ZERO));
            let sigma = (blur.value() * crate::paint::instance::SHADOW_SIGMA_SCALE)
                .max(crate::paint::instance::SHADOW_SIGMA_MIN);
            let pad = crate::paint::instance::SHADOW_PAD_SIGMAS * sigma + 1.0;
            self.push_shadow_damage(
                context,
                primitive.rect.translate(primitive.offset),
                PhysicalPx::new(pad),
            );
        }

        let background = context
            .tree
            .animated_fill_at(self.node.index() as usize)
            .or(self.patch.background)
            .or(if spec.background.is_transparent() {
                None
            } else {
                Some(spec.background)
            })
            .map(|color| color.with_opacity(opacity));
        let border = self
            .patch
            .border
            .or(spec.border)
            .filter(|border| border.width > LogicalPx::ZERO && !border.color.is_transparent())
            .map(|border| crate::paint::primitive::Border {
                width: border.width,
                color: border.color.with_opacity(opacity),
            });
        let gradient = spec
            .gradient
            .map(|gradient| Gradient {
                from: gradient.from.with_opacity(opacity),
                to: gradient.to.with_opacity(opacity),
                kind: gradient.kind,
            })
            .filter(|gradient| !(gradient.from.is_transparent() && gradient.to.is_transparent()));

        match gradient {
            Some(gradient) => {
                self.push(
                    context,
                    Primitive::Quad(Quad {
                        bounds: self.bounds,
                        corner_radius: radii,
                        paint: QuadPaint::Gradient(gradient),
                    }),
                );
                self.push_damage(context, self.bounds, physical_px(1.0));
                if let Some(border) = border {
                    self.push(
                        context,
                        Primitive::Quad(Quad {
                            bounds: self.bounds,
                            corner_radius: radii,
                            paint: QuadPaint::Solid {
                                fill: Color::TRANSPARENT,
                                border: Some(border),
                            },
                        }),
                    );
                }
            }
            None => {
                let fill = background.unwrap_or(Color::TRANSPARENT);
                if !fill.is_transparent() || border.is_some() {
                    self.push(
                        context,
                        Primitive::Quad(Quad {
                            bounds: self.bounds,
                            corner_radius: radii,
                            paint: QuadPaint::Solid { fill, border },
                        }),
                    );
                    self.push_damage(context, self.bounds, physical_px(1.0));
                }
            }
        }
    }

    fn emit_focus_ring(&mut self, context: &mut PaintContext<'_>, opacity: f32) {
        if !self.focused {
            return;
        }
        let radii = self.spec.clone().unwrap_or_default().corner_radius;
        if let Some(ring) = self.patch.focus_ring
            && ring.width > LogicalPx::ZERO
            && !ring.color.with_opacity(opacity).is_transparent()
        {
            let mut radii = radii;
            for radius in &mut radii {
                *radius += ring.offset;
            }
            let bounds = self.bounds.outset(ring.offset);
            self.push(
                context,
                Primitive::Quad(Quad {
                    bounds,
                    corner_radius: radii,
                    paint: QuadPaint::Solid {
                        fill: Color::TRANSPARENT,
                        border: Some(crate::paint::primitive::Border {
                            width: ring.width,
                            color: ring.color.with_opacity(opacity),
                        }),
                    },
                }),
            );
            self.push_damage(context, bounds, physical_px(1.0));
        }
    }

    fn emit_node_damage(&mut self, context: &mut PaintContext<'_>) {
        if self.emitted > 0 || !self.node_damage.is_empty() {
            let damage = self.node_damage.translate(negate(self.offset));
            context
                .damage
                .push_logical(damage, physical_px(1.0), self.clip);
        }
    }

    fn emit_geometry_chunk(
        &mut self,
        context: &mut PaintContext<'_>,
        id: crate::paint::geometry::GeometryId,
        range: std::ops::Range<u32>,
        opacity: f32,
    ) {
        self.push(
            context,
            Primitive::Geometry(GeometryDraw {
                id,
                transform: self.geometry_emit,
                color: self
                    .patch
                    .foreground
                    .or(self.foreground)
                    .unwrap_or(Color::WHITE)
                    .with_opacity(opacity),
                range,
            }),
        );
    }

    fn emit_content(&mut self, context: &mut PaintContext<'_>, opacity: f32) {
        match std::mem::replace(&mut self.content, Content::Box) {
            Content::Box => {}

            Content::Canvas(canvas) => {
                let origin = LogicalPoint::new(
                    self.bounds.origin.x + self.content_offset.x,
                    self.bounds.origin.y + self.content_offset.y,
                );
                let mut skipped = 0usize;
                let canvas = if canvas_has_text(&canvas) {
                    let lines = context
                        .canvas_text
                        .get(&self.node)
                        .map(|entry| entry.lines.as_slice());
                    let resolved =
                        resolved_canvas(&canvas, lines, context.atlases, &mut 0usize, &mut skipped);
                    Arc::new(resolved)
                } else {
                    canvas
                };
                let extent = canvas_content_extent(&canvas, self.scale, context.geometry)
                    .translate(origin)
                    .union(self.bounds);
                self.note_painted(extent);
                self.push(
                    context,
                    Primitive::Canvas(CanvasDraw {
                        canvas,
                        offset: origin,
                    }),
                );
                context.unresolved_canvas_text += skipped;
                context
                    .damage
                    .push_logical(extent, physical_px(1.0), self.clip);
            }
            Content::Text(laid) => {
                if laid {
                    self.emit_text(context, opacity);
                }
            }
            Content::Image(content) => self.emit_image(context, &content, opacity),
        }
    }

    fn emit_text(&mut self, context: &mut PaintContext<'_>, opacity: f32) {
        let ready = context
            .tree
            .text_slot(self.node)
            .is_some_and(|slot| slot.laid() && !slot.raster_pending());
        if !ready {
            if !context.stale_text.contains(&self.node) {
                context.stale_text.push(self.node);
            }
            return;
        }
        let Some(snapshot) = text_paint_snapshot(context.tree, self.node) else {
            return;
        };
        if let Some(atlases) = context.atlases
            && (snapshot.generation != atlases.mono_epoch
                || snapshot.color_generation != atlases.color_epoch)
        {
            if !context.stale_text.contains(&self.node) {
                context.stale_text.push(self.node);
            }
            return;
        }
        let origin = LogicalPoint::new(
            self.bounds.origin.x + self.content_offset.x,
            self.bounds.origin.y + self.content_offset.y,
        );
        let style = &snapshot.style;
        let decorations = text_decorations(context.tree, self.node);
        if let Some(decorations) = &decorations {
            for rect in &decorations.selection {
                self.emit_solid_quad(
                    context,
                    rect.translate(origin),
                    LogicalPx::ZERO,
                    decorations.selection_color,
                    opacity,
                );
            }
        }
        let inline_paints: SmallVec<[(u64, Option<InlineBoxPaint>); 4]> = context
            .tree
            .text_content(self.node)
            .map(|content| {
                content
                    .inline_boxes
                    .iter()
                    .map(|spec| (spec.id, spec.paint))
                    .collect()
            })
            .unwrap_or_default();
        let mut runs_consumed = 0usize;
        let mut runs_total = 0usize;
        let mut runs_mismatch = false;
        if let Some((layout, runs)) = snapshot.block.whole_painted() {
            runs_total = runs.len();
            for line in &layout.lines {
                let mut backgrounds = line.background_quads(style);
                if line.clipped {
                    crate::text::shape::truncate_line_rects(
                        &mut backgrounds,
                        line.offset,
                        line.advance,
                    );
                }
                for background in backgrounds
                    .iter()
                    .filter(|background| background.is_visible())
                {
                    self.emit_solid_quad(
                        context,
                        background.rect.translate(origin),
                        background.corner_radius,
                        background.color,
                        opacity,
                    );
                }
            }
            let mut runs = runs.iter();
            for line in &layout.lines {
                for item in &line.items {
                    match item {
                        crate::text::shape::LayoutItem::GlyphRun(_) => {
                            let Some(header) = runs.next() else {
                                runs_mismatch = true;
                                break;
                            };
                            runs_consumed += 1;
                            self.emit_text_glyph_run(
                                context, &snapshot, style, header, origin, opacity,
                            );
                        }
                        crate::text::shape::LayoutItem::InlineBox(inline) => {
                            self.emit_text_inline_box(
                                context,
                                &inline_paints,
                                inline,
                                origin,
                                opacity,
                            );
                        }
                    }
                }
                self.emit_text_decorations_line(context, style, line, origin, opacity);
            }
        } else {
            for (paragraph_index, paragraph) in snapshot.block.paragraphs().iter().enumerate() {
                let local = snapshot.block.layouts()[paragraph_index].layout();
                let paragraph_origin = LogicalPoint::new(origin.x, origin.y + paragraph.top);
                let paint = snapshot.block.paint(paragraph_index);
                runs_total += paint.map_or(0, |paint| paint.runs.len());
                for line in &local.lines {
                    let mut backgrounds = line.background_quads(style);
                    if line.clipped {
                        crate::text::shape::truncate_line_rects(
                            &mut backgrounds,
                            line.offset,
                            line.advance,
                        );
                    }
                    for background in backgrounds
                        .iter()
                        .filter(|background| background.is_visible())
                    {
                        self.emit_solid_quad(
                            context,
                            background.rect.translate(paragraph_origin),
                            background.corner_radius,
                            background.color,
                            opacity,
                        );
                    }
                }
                let mut runs = paint.map(|paint| paint.runs.iter()).into_iter().flatten();
                for line in &local.lines {
                    for item in &line.items {
                        match item {
                            crate::text::shape::LayoutItem::GlyphRun(_) => {
                                let Some(header) = runs.next() else {
                                    runs_mismatch = true;
                                    break;
                                };
                                runs_consumed += 1;
                                self.emit_text_glyph_run(
                                    context,
                                    &snapshot,
                                    style,
                                    header,
                                    paragraph_origin,
                                    opacity,
                                );
                            }
                            crate::text::shape::LayoutItem::InlineBox(inline) => {
                                self.emit_text_inline_box(
                                    context,
                                    &inline_paints,
                                    inline,
                                    paragraph_origin,
                                    opacity,
                                );
                            }
                        }
                    }
                    self.emit_text_decorations_line(
                        context,
                        style,
                        line,
                        paragraph_origin,
                        opacity,
                    );
                }
            }
        }
        if (runs_mismatch || runs_consumed != runs_total)
            && !context.stale_text.contains(&self.node)
        {
            context.stale_text.push(self.node);
        }
        if let Some(decorations) = decorations {
            for rect in &decorations.underlines {
                self.emit_solid_quad(
                    context,
                    rect.translate(origin),
                    LogicalPx::ZERO,
                    decorations.composition_color,
                    opacity,
                );
            }
            if let Some(placeholder) = &decorations.placeholder {
                let live = context
                    .atlases
                    .is_none_or(|atlases| atlases.line_is_live(placeholder));
                if live {
                    let color = decorations.placeholder_fill;
                    self.emit_placeholder(context, placeholder, color, origin, opacity);
                } else if !context.stale_text.contains(&self.node) {
                    context.stale_text.push(self.node);
                }
            }
            if let Some(caret) = decorations.caret {
                self.emit_solid_quad(
                    context,
                    caret.translate(origin),
                    LogicalPx::ZERO,
                    decorations.caret_color,
                    opacity,
                );
            }
        }
    }

    fn emit_text_glyph_run(
        &mut self,
        context: &mut PaintContext<'_>,
        snapshot: &TextPaintSnapshot,
        style: &crate::text::ResolvedTextStyle,
        header: &crate::text::RunHeader,
        origin: LogicalPoint,
        opacity: f32,
    ) {
        let glyphs = glyph_run_glyphs(
            &header.quads,
            header.has_blank(),
            context.scale,
            snapshot.generation,
            snapshot.color_generation,
            origin,
        );
        if glyphs.is_empty() {
            return;
        }
        let mut glyph_bounds = LogicalRect::default();
        for glyph in &glyphs {
            glyph_bounds =
                glyph_bounds.union(LogicalRect::from_origin_size(glyph.position, glyph.size));
        }
        let color = header
            .color
            .or(style.explicit_color)
            .or(self.foreground)
            .unwrap_or(Color::BLACK)
            .with_opacity(opacity);
        if color.is_transparent() {
            return;
        }
        self.push(context, Primitive::GlyphRun(GlyphRun { color, glyphs }));
        self.push_damage(context, glyph_bounds, physical_px(0.0));
    }

    fn emit_text_inline_box(
        &mut self,
        context: &mut PaintContext<'_>,
        inline_paints: &SmallVec<[(u64, Option<InlineBoxPaint>); 4]>,
        inline: &crate::text::ShapedInlineBox,
        origin: LogicalPoint,
        opacity: f32,
    ) {
        let paint = inline_paints
            .iter()
            .find(|(id, _)| *id == inline.id)
            .and_then(|(_, paint)| *paint);
        self.emit_inline_box(context, inline.rect, inline.id, paint, origin, opacity);
    }

    fn emit_text_decorations_line(
        &mut self,
        context: &mut PaintContext<'_>,
        style: &crate::text::ResolvedTextStyle,
        line: &crate::text::shape::LayoutLine,
        origin: LogicalPoint,
        opacity: f32,
    ) {
        let mut decorations = line.decoration_quads(style, self.foreground);
        if line.clipped {
            crate::text::shape::clamp_line_rects(&mut decorations, line.offset, line.advance);
        }
        for decoration in decorations {
            self.emit_solid_quad(
                context,
                decoration.rect.translate(origin),
                decoration.corner_radius,
                decoration.color,
                opacity,
            );
        }
    }

    fn emit_solid_quad(
        &mut self,
        context: &mut PaintContext<'_>,
        bounds: LogicalRect,
        corner_radius: LogicalPx,
        color: Color,
        opacity: f32,
    ) {
        let color = color.with_opacity(opacity);
        if color.is_transparent() || bounds.is_empty() {
            return;
        }
        self.push(
            context,
            Primitive::Quad(Quad {
                bounds,
                corner_radius: [corner_radius; 4],
                paint: QuadPaint::Solid {
                    fill: color,
                    border: None,
                },
            }),
        );
        self.push_damage(context, bounds, physical_px(0.0));
    }

    fn emit_placeholder(
        &mut self,
        context: &mut PaintContext<'_>,
        line: &ShapedLine,
        color: Color,
        origin: LogicalPoint,
        opacity: f32,
    ) {
        for shaped_line in &line.lines {
            for background in shaped_line
                .backgrounds
                .iter()
                .filter(|background| background.is_visible())
            {
                self.emit_solid_quad(
                    context,
                    background.rect.translate(origin),
                    background.corner_radius,
                    background.color,
                    opacity,
                );
            }
        }
        let color = color.with_opacity(opacity);
        if color.is_transparent() {
            return;
        }
        for shaped_line in &line.lines {
            for item in &shaped_line.items {
                let ShapedTextItem::GlyphRun(run) = item else {
                    continue;
                };
                let glyphs = glyph_run_glyphs(
                    &run.quads,
                    true,
                    line.scale,
                    line.atlas_generation,
                    line.color_atlas_generation,
                    origin,
                );
                if glyphs.is_empty() {
                    continue;
                }
                let mut bounds = LogicalRect::default();
                for glyph in &glyphs {
                    bounds =
                        bounds.union(LogicalRect::from_origin_size(glyph.position, glyph.size));
                }
                self.push(context, Primitive::GlyphRun(GlyphRun { color, glyphs }));
                self.push_damage(context, bounds, physical_px(0.0));
            }
        }
    }

    fn emit_image(&mut self, context: &mut PaintContext<'_>, content: &ImageContent, opacity: f32) {
        let Some(resources) = context.resources else {
            return;
        };
        let Some(image) = content
            .source()
            .resource()
            .and_then(|resource| resources.image(resource))
        else {
            return;
        };
        let intrinsic = image.intrinsic(context.scale);
        let bounds = self.bounds;
        let Some(rect) = fit_bounds(bounds, content.fit(), intrinsic) else {
            return;
        };
        let Some(target) = variant_target(bounds, content.fit(), intrinsic, context.scale) else {
            return;
        };
        let Some(tile) = image.variant_for(resources, target) else {
            return;
        };
        let tile = match content.fit() {
            ImageFit::Cover => {
                let Some(tile) = cover_tile(bounds, intrinsic, tile) else {
                    return;
                };
                tile
            }
            ImageFit::Contain | ImageFit::Fill => tile,
        };
        let modulation = match content.tint() {
            crate::node::image::ImageTint::Fixed => {
                self.patch.foreground.unwrap_or(content.modulation())
            }
            crate::node::image::ImageTint::FollowForeground => {
                self.foreground.unwrap_or(content.modulation())
            }
        }
        .with_opacity(opacity);
        if modulation.is_transparent() || rect.size.is_empty() {
            return;
        }
        self.push(
            context,
            Primitive::Image(Image {
                bounds: rect,
                tile,
                modulation,
            }),
        );
        self.push_damage(context, rect, physical_px(0.0));
    }

    fn emit_inline_box(
        &mut self,
        context: &mut PaintContext<'_>,
        rect: LogicalRect,
        id: u64,
        paint: Option<InlineBoxPaint>,
        origin: LogicalPoint,
        opacity: f32,
    ) {
        let bounds = rect.translate(origin);
        if bounds.size.width <= LogicalPx::ZERO || bounds.size.height <= LogicalPx::ZERO {
            return;
        }
        match paint {
            None => {}
            Some(InlineBoxPaint::Quad {
                color,
                corner_radius,
            }) => {
                let color = color.with_opacity(opacity);
                if color.is_transparent() {
                    return;
                }
                self.push(
                    context,
                    Primitive::Quad(Quad {
                        bounds,
                        corner_radius,
                        paint: QuadPaint::Solid {
                            fill: color,
                            border: None,
                        },
                    }),
                );
                self.push_damage(context, bounds, physical_px(0.0));
            }
            Some(InlineBoxPaint::Image {
                resource,
                modulation,
            }) => {
                let Some(resources) = context.resources else {
                    if !context.skipped_inline_images.contains(&id) {
                        context.skipped_inline_images.push(id);
                    }
                    return;
                };
                let Some(image) = resources.image(resource) else {
                    if !context.skipped_inline_images.contains(&id) {
                        context.skipped_inline_images.push(id);
                    }
                    return;
                };
                let intrinsic = image.intrinsic(self.scale);
                let Some(target) = variant_target(bounds, ImageFit::Fill, intrinsic, self.scale)
                else {
                    return;
                };
                let Some(tile) = image.variant_for(resources, target) else {
                    if !context.skipped_inline_images.contains(&id) {
                        context.skipped_inline_images.push(id);
                    }
                    return;
                };
                let modulation = modulation.with_opacity(opacity);
                if modulation.is_transparent() {
                    return;
                }
                self.push(
                    context,
                    Primitive::Image(Image {
                        bounds,
                        tile,
                        modulation,
                    }),
                );
                self.push_damage(context, bounds, physical_px(0.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{rc::Rc, sync::Arc};

    use super::PaintPass;
    use crate::{
        focus::visible::FocusPaint,
        math::{
            DevicePixelRatio, DeviceRect, LogicalPoint, LogicalPx, LogicalRect, Transform, Vec2,
            dp, physical_px, px,
        },
        node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
        paint::{
            canvas::Canvas,
            color::{Color, ColorResolver},
            geometry::{GeometryDesc, GeometryId, GeometryPipeline, IndexType, Topology},
            geometry_store::GeometryStore,
            instance::InstanceEncoder,
            primitive::{
                Border, CanvasDraw, GeometryDraw, GlyphRun, Gradient, GradientKind, Path,
                Primitive, Quad, QuadPaint,
            },
            scene::{ChainId, ChunkId, ChunkStore},
            style::{Clip, FocusRing, PaintSpec, ShadowSpec, Shadows, Style, StylePatch},
            style_builder::StyleBuilder,
        },
        render::damage::DamageAccumulator,
        text::{
            InlineAlign, InlineBoxPaint, InlineBoxSpec, ShapedGlyphRun, ShapedInlineBox,
            ShapedLine, ShapedQuad, ShapedTextItem, ShapedTextLine, TextContent, TextStylePatch,
        },
    };

    fn frame() -> DeviceRect {
        DeviceRect::new(dp(0), dp(0), dp(400), dp(300))
    }

    fn collect_render_order(tree: &NodeTree, node: NodeId, out: &mut Vec<ChunkId>) {
        for index in 0..tree.chunk_count(node) {
            if let Some(chunk) = tree.chunk_at(node, index) {
                out.push(chunk);
            }
        }
        for child in tree.children_ids(node) {
            collect_render_order(tree, child, out);
        }
    }

    struct Harness {
        tree: NodeTree,
        damage: DamageAccumulator,
        order: Vec<ChunkId>,
        scroll_slots: Vec<crate::render::delta::ScrollSlotPaint>,
        scroll_slot_nodes: Vec<crate::node::id::NodeId>,
        atlases: Option<crate::window::canvas_text::GlyphAtlases>,
        resources: Option<crate::resources::ResourceCache>,
        geometry: crate::paint::geometry_store::GeometryStore,
        focused: Option<crate::node::id::NodeId>,
        scale: DevicePixelRatio,
        canvas_text:
            ahash::HashMap<crate::node::id::NodeId, crate::window::canvas_text::ResolvedCanvasText>,
        removed_chunks: Vec<ChunkId>,
    }

    impl Harness {
        fn new() -> Self {
            Self::with_scale(1.0)
        }

        fn with_scale(factor: f32) -> Self {
            let scale = DevicePixelRatio::new(factor).expect("合法 scale");
            Self {
                tree: NodeTree::new(),
                damage: DamageAccumulator::new(scale),
                order: Vec::new(),
                scroll_slots: Vec::new(),
                scroll_slot_nodes: Vec::new(),
                atlases: None,
                resources: None,
                geometry: crate::paint::geometry_store::GeometryStore::new(),
                focused: None,
                scale,
                canvas_text: ahash::HashMap::default(),
                removed_chunks: Vec::new(),
            }
        }

        fn scene(&self) -> &ChunkStore {
            &self.tree.chunks
        }

        fn try_paint(&mut self) -> Result<super::PaintReport, crate::error::EngineError> {
            self.damage.reset(self.scale);
            self.removed_chunks.clear();
            let geometry = &self.geometry;
            let mut pass = PaintPass {
                tree: &mut self.tree,
                geometry,
                damage: &mut self.damage,
                scale: self.scale,
                frame: frame(),
                removed_chunks: &mut self.removed_chunks,
                focus: FocusPaint {
                    target: self.focused,
                    visible: true,
                },
                atlases: self.atlases,
                resources: self.resources.as_ref(),
                canvas_text: &self.canvas_text,
                scroll_slots: &mut self.scroll_slots,
                scroll_slot_nodes: &mut self.scroll_slot_nodes,
                effect_work: &[],
                #[cfg(feature = "test-support")]
                log: crate::test_support::record::PaintLog::default(),
            };
            let report = pass.run()?;
            self.order = self.tree.chunks.order().to_vec();
            Ok(report)
        }

        fn paint(&mut self) -> super::PaintReport {
            self.try_paint().expect("paint")
        }

        fn try_paint_incremental(
            &mut self,
            dirty: &[crate::node::id::NodeId],
            effect_work: &[crate::node::id::NodeId],
        ) -> Result<super::PaintReport, crate::error::EngineError> {
            self.damage.reset(self.scale);
            let geometry = &self.geometry;
            let mut pass = PaintPass {
                tree: &mut self.tree,
                geometry,
                damage: &mut self.damage,
                scale: self.scale,
                frame: frame(),
                removed_chunks: &mut self.removed_chunks,
                focus: FocusPaint {
                    target: self.focused,
                    visible: true,
                },
                atlases: self.atlases,
                resources: self.resources.as_ref(),
                canvas_text: &self.canvas_text,
                scroll_slots: &mut self.scroll_slots,
                scroll_slot_nodes: &mut self.scroll_slot_nodes,
                effect_work,
                #[cfg(feature = "test-support")]
                log: crate::test_support::record::PaintLog::default(),
            };
            let report = pass.run_incremental(dirty)?;
            self.order = self.tree.chunks.order().to_vec();
            Ok(report)
        }

        fn paint_incremental(&mut self, dirty: &[crate::node::id::NodeId]) -> super::PaintReport {
            self.try_paint_incremental(dirty, &[])
                .expect("incremental paint")
        }

        fn paint_incremental_work(&mut self) -> super::PaintReport {
            self.removed_chunks.clear();
            let removed: Vec<ChunkId> = self.tree.drain_removed_chunks().collect();
            self.removed_chunks.extend(removed);
            let _ = self.tree.take_order_dirty();
            let dirty = self.tree.take_paint_work();
            let effect_work = self.tree.take_effect_work();
            let report = self
                .try_paint_incremental(&dirty, &effect_work)
                .expect("incremental paint");
            self.tree.recycle(effect_work);
            self.tree.recycle(dirty);
            self.removed_chunks.clear();
            report
        }

        fn full_order(&self) -> Vec<ChunkId> {
            let mut order = Vec::new();
            collect_render_order(&self.tree, self.tree.root(), &mut order);
            order
        }

        fn mark_paint(&mut self, node: crate::node::id::NodeId) {
            let _ = self.tree.mark_paint(node);
        }

        fn mark_dirty(&mut self, nodes: &[crate::node::id::NodeId]) {
            for node in nodes {
                let _ = self.tree.mark_paint(*node);
            }
        }
    }

    fn fixed_style(width: f32, height: f32) -> Style {
        StyleBuilder::new().size(px(width), px(height)).build()
    }

    fn with_white() -> PaintSpec {
        PaintSpec {
            background: Color::WHITE,
            ..PaintSpec::default()
        }
    }

    fn layout_all(tree: &mut NodeTree) {
        let order: Vec<_> = tree.dfs_ids();
        for (index, id) in order.iter().enumerate() {
            let bounds = LogicalRect::new(px(0.0), px((index as f32) * 20.0), px(100.0), px(20.0));
            let layout = crate::node::tree::LayoutBox {
                bounds,
                border: crate::math::LogicalEdges::ZERO,
            };
            let _ = tree.set_layout_for_test(*id, layout);
        }
    }

    fn chunk_has_glyph_runs(harness: &Harness, node: crate::node::id::NodeId) -> bool {
        harness
            .tree
            .chunk_of(node)
            .and_then(|chunk| harness.scene().chunk_primitives(chunk))
            .is_some_and(|primitives| {
                primitives
                    .iter()
                    .any(|primitive| matches!(primitive, Primitive::GlyphRun(_)))
            })
    }

    fn chunk_primitives(harness: &Harness, node: crate::node::id::NodeId) -> Vec<Primitive> {
        let chunk = harness.tree.chunk_of(node).expect("chunk");
        harness
            .scene()
            .chunk_primitives(chunk)
            .expect("存在")
            .to_vec()
    }

    fn palette_alpha_of(harness: &Harness, node: crate::node::id::NodeId) -> f32 {
        let effect = harness
            .tree
            .chunk_of(node)
            .map_or(crate::paint::scene::CHUNK_EFFECT_NONE, |chunk| {
                harness.scene().chunk_effect(chunk)
            });
        if effect == crate::paint::scene::CHUNK_EFFECT_NONE {
            1.0
        } else {
            harness.tree.chains().palettes().alpha(effect)
        }
    }

    fn group_faded(
        harness: &Harness,
        node: crate::node::id::NodeId,
        color: Color,
        alpha: f32,
    ) -> Color {
        if palette_alpha_of(harness, node) == 1.0 {
            color.with_opacity(alpha)
        } else {
            color
        }
    }

    fn group_alpha_total(harness: &Harness, node: crate::node::id::NodeId, alpha: f32) -> f32 {
        let palette = palette_alpha_of(harness, node);
        if palette == 1.0 { alpha } else { palette }
    }

    fn damage_covers(rects: &[DeviceRect], target: DeviceRect) -> bool {
        (target.y0.value()..target.y1.value()).all(|y| {
            (target.x0.value()..target.x1.value()).all(|x| {
                rects.iter().any(|rect| {
                    rect.x0.value() <= x
                        && x < rect.x1.value()
                        && rect.y0.value() <= y
                        && y < rect.y1.value()
                })
            })
        })
    }

    fn set_layout(tree: &mut NodeTree, node: crate::node::id::NodeId, bounds: LogicalRect) {
        let layout = crate::node::tree::LayoutBox {
            bounds,
            border: crate::math::LogicalEdges::ZERO,
        };
        assert!(tree.set_layout_for_test(node, layout), "布局写入");
    }

    #[test]
    fn scrolling_only_moves_the_slot_offset_not_the_chunk_bytes() {
        use crate::{
            interaction::{ScrollAxes, ScrollSlot},
            math::LogicalSize,
        };

        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("container");
        let child = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(100.0), px(20.0)))
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("child");
        layout_all(&mut h.tree);
        h.tree
            .ensure_interaction(container)
            .expect("interaction")
            .scroll = Some(ScrollSlot {
            offset: LogicalPoint::ZERO,
            content: LogicalSize::new(px(100.0), px(400.0)),
            axes: ScrollAxes::Vertical,
            line_height: px(48.0),
        });
        h.tree.note_scroll_container(container);

        let first = h.paint();
        assert!(first.rebuilt >= 2, "首帧两条 chunk 都要建");
        assert_eq!(h.scroll_slots.len(), 2, "槽位 0 是哨兵，滚动容器占 1");
        assert_eq!(h.scroll_slots[1].offset, LogicalPoint::ZERO);
        let container_box = h.tree.get(container).expect("container").layout().bounds;
        assert_eq!(
            h.scroll_slots[1].viewport,
            DeviceRect::new(
                dp(container_box.origin.x.value() as i32),
                dp(container_box.origin.y.value() as i32),
                dp((container_box.origin.x + container_box.size.width).value() as i32),
                dp((container_box.origin.y + container_box.size.height).value() as i32),
            ),
            "视口 = 容器的 padding box（物理像素）"
        );
        let before = chunk_primitives(&h, child);
        let scroll_chain = h
            .scene()
            .chunk_chain(h.tree.chunk_of(child).expect("child chunk"));
        assert!(
            h.tree.chains().chain_clip(scroll_chain).is_none(),
            "滚动边界必须清空 chain 的 clip：视口 clip 在内容坐标里随滚动移动，挂进 chain 就要求\
             每滚一像素重编码全部 chunk（改由槽位的屏幕裁剪区做每 op scissor）"
        );
        let quad_bounds = |primitives: &[Primitive]| {
            primitives
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Quad(quad) => Some(quad.bounds),
                    _ => None,
                })
                .expect("child 有背景 quad")
        };
        let child_bounds = h.tree.get(child).expect("child").layout().bounds;
        assert_eq!(
            quad_bounds(&before),
            LogicalRect::from_origin_size(LogicalPoint::ZERO, child_bounds.size),
            "图元烘焙在节点局部空间（位置由 chunk 的 TransformNode.translate 外提）"
        );
        let chunk = h.tree.chunk_of(child).expect("child chunk");
        let translate = h.scene().chunk_translate(chunk);
        assert_ne!(
            translate,
            crate::paint::scene::CHUNK_TRANSLATE_NONE,
            "Quad-only chunk 必须把节点位置外提到 transform 通道"
        );
        assert_eq!(
            h.tree.chains().translate_at(translate),
            Some(child_bounds.origin),
            "chunk translate = 节点绝对原点 − 滚动槽烘焙原点"
        );
        let version = h.scene().chunk_payload(chunk);
        h.tree.scroll_slot_mut(container).expect("slot").offset =
            LogicalPoint::new(px(0.0), px(30.0));
        let second = h.paint();
        assert_eq!(second.rebuilt, 0, "滚动不得重建任何 chunk");
        assert_eq!(
            h.scroll_slots[1].offset,
            LogicalPoint::new(px(0.0), px(30.0)),
            "位移进槽位表"
        );
        assert_eq!(
            chunk_primitives(&h, child),
            before,
            "滚动不得改图元字节（偏移在绘制期由 GPU 加上）"
        );
        assert_eq!(
            h.scene().chunk_payload(chunk),
            version,
            "图元没变 ⇒ 内容版本不得前进（否则合成端会重编码）"
        );
        assert_eq!(
            h.scene().chunk_scroll(chunk),
            1,
            "chunk 必须登记滚动槽 1（编码器据此生成 FrameOp::Instances.scroll）"
        );
    }

    #[test]
    fn a_quad_only_chunk_externalizes_the_origin_while_shadow_and_text_chunks_stay_baked() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let solid = NodeBuilder::boxed()
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("solid");
        let shadowed = NodeBuilder::boxed()
            .paint(shadowed())
            .build(&mut h.tree, root)
            .expect("shadowed");
        let text = spawn_text(
            &mut h,
            TextContent::new("ab", TextStylePatch::new(px(16.0))),
            shaped_line(
                vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 0.0))],
                Vec::new(),
            ),
        );
        layout_all(&mut h.tree);
        h.paint();

        let solid_bounds = h.tree.get(solid).expect("solid node").layout().bounds;
        let solid_chunk = h.tree.chunk_of(solid).expect("solid chunk");
        let translate = h.scene().chunk_translate(solid_chunk);
        assert_ne!(
            translate,
            crate::paint::scene::CHUNK_TRANSLATE_NONE,
            "全 Quad 的 chunk 必须外提节点位置"
        );
        assert_eq!(
            h.tree.chains().translate_at(translate),
            Some(solid_bounds.origin),
            "translate = 节点绝对原点（无滚动时 bake 为 0）"
        );
        let quad_bounds = |node: crate::node::id::NodeId| {
            chunk_primitives(&h, node)
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Quad(quad) => Some(quad.bounds),
                    _ => None,
                })
                .expect("背景 quad")
        };
        assert_eq!(
            quad_bounds(solid),
            LogicalRect::from_origin_size(LogicalPoint::ZERO, solid_bounds.size),
            "外提后图元从节点局部原点发射"
        );

        let shadowed_bounds = h.tree.get(shadowed).expect("shadowed node").layout().bounds;
        let shadowed_chunk = h.tree.chunk_of(shadowed).expect("shadowed chunk");
        assert_eq!(
            h.scene().chunk_translate(shadowed_chunk),
            crate::paint::scene::CHUNK_TRANSLATE_NONE,
            "带 Shadow 的 chunk 不在外提范围（AA/子像素高风险）"
        );
        assert_eq!(
            quad_bounds(shadowed),
            shadowed_bounds,
            "未外提的 chunk 保持位置烘焙（烘焙空间 = 布局绝对坐标 − 滚动位移）"
        );

        let text_chunk = h.tree.chunk_of(text).expect("text chunk");
        assert_eq!(
            h.scene().chunk_translate(text_chunk),
            crate::paint::scene::CHUNK_TRANSLATE_NONE,
            "含 GlyphRun 的 chunk 保持位置烘焙（混合 kind 不外提）"
        );
    }

    #[test]
    fn a_layout_move_updates_the_chunk_translate_without_re_emitting() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let start = LogicalRect::new(px(40.0), px(30.0), px(20.0), px(10.0));
        let node = NodeBuilder::boxed()
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("node");
        set_layout(&mut h.tree, node, start);
        h.paint();
        let chunk = h.tree.chunk_of(node).expect("chunk");
        let version = h.scene().chunk_payload(chunk);
        let primitives = chunk_primitives(&h, node);

        let moved = LogicalRect::new(px(120.0), px(80.0), px(20.0), px(10.0));
        set_layout(&mut h.tree, node, moved);
        assert!(h.tree.mark_translate_change(node), "标记纯位移");
        let report = h.paint();
        assert_eq!(report.rebuilt, 0, "仅位置变化不得重发射 chunk");
        assert_eq!(
            h.scene().chunk_payload(chunk),
            version,
            "chunk 内容版本不得前进（否则合成端会重编码）"
        );
        assert_eq!(chunk_primitives(&h, node), primitives, "图元字节不得变化");
        let translate = h.scene().chunk_translate(chunk);
        assert_eq!(
            h.tree.chains().translate_at(translate),
            Some(moved.origin),
            "palette 平移必须更新到新位置"
        );
        let covers = |rect: LogicalRect| {
            h.damage.rects().iter().any(|damage| {
                let x = rect.origin.x.value() as i32 + 1;
                let y = rect.origin.y.value() as i32 + 1;
                damage.x0.value() <= x
                    && x < damage.x1.value()
                    && damage.y0.value() <= y
                    && y < damage.y1.value()
            })
        };
        assert!(covers(start), "damage 必须覆盖旧位置");
        assert!(covers(moved), "damage 必须覆盖新位置");
    }

    #[test]
    fn a_full_frame_reuses_the_externalized_chunk_after_a_layout_move() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("node");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(40.0), px(30.0), px(20.0), px(10.0)),
        );
        h.paint();
        let chunk = h.tree.chunk_of(node).expect("chunk");
        let version = h.scene().chunk_payload(chunk);
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(200.0), px(160.0), px(20.0), px(10.0)),
        );
        assert!(h.tree.mark_translate_change(node), "标记纯位移");
        let report = h.paint();
        assert_eq!(report.rebuilt, 0, "全量帧也不得因纯位移重发射");
        assert_eq!(
            h.scene().chunk_payload(chunk),
            version,
            "全量帧的纯位移不得推进内容版本"
        );
    }
    #[test]
    fn geometry_chunk_damage_uses_the_chunk_aabb_and_transform() {
        let chunk = LogicalRect::new(px(0.0), px(0.0), px(200.0), px(200.0));
        let damage = super::geometry_chunk_damage(
            crate::math::Transform::IDENTITY,
            chunk,
            LogicalPoint::ZERO,
        );
        assert_eq!(damage, chunk, "无变换 / 无滚动时块 AABB 原样");

        let scrolled = super::geometry_chunk_damage(
            crate::math::Transform::IDENTITY,
            chunk,
            LogicalPoint::new(px(0.0), px(50.0)),
        );
        assert_eq!(
            scrolled,
            LogicalRect::new(px(0.0), px(-50.0), px(200.0), px(200.0)),
            "祖先滚动累计值要换算到屏幕坐标"
        );

        let moved = super::geometry_chunk_damage(
            crate::math::Transform::translate(px(30.0), px(40.0)),
            chunk,
            LogicalPoint::ZERO,
        );
        assert_eq!(
            moved,
            LogicalRect::new(px(30.0), px(40.0), px(200.0), px(200.0))
        );

        assert!(
            super::geometry_chunk_damage(
                crate::math::Transform::IDENTITY,
                LogicalRect::default(),
                LogicalPoint::ZERO
            )
            .is_empty()
        );
    }

    #[test]
    fn background_and_border_fit_one_quad() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(PaintSpec {
                background: Color::WHITE,
                border: Some(Border {
                    width: px(1.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let report = h.paint();
        assert_eq!(report.rebuilt, 1, "只有真正产生像素的节点计入重建");
        assert!(
            report.damage.rects > 0 || report.damage.full,
            "产生像素的节点必须累积 damage"
        );
        let primitives = chunk_primitives(&h, node);
        assert_eq!(primitives.len(), 1);
        match &primitives[0] {
            Primitive::Quad(quad) => match &quad.paint {
                QuadPaint::Solid { fill, border } => {
                    assert!(!fill.is_transparent());
                    assert!(border.is_some());
                }
                QuadPaint::Gradient(_) => panic!("应为实色"),
            },
            _ => panic!("应为 Quad"),
        }
    }

    #[test]
    fn gradient_plus_border_is_two_quads() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(PaintSpec {
                gradient: Some(Gradient {
                    from: Color::WHITE,
                    to: Color::BLACK,
                    kind: GradientKind::Horizontal,
                }),
                border: Some(Border {
                    width: px(1.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let primitives = chunk_primitives(&h, node);
        assert_eq!(primitives.len(), 2);
        assert!(matches!(primitives[0], Primitive::Quad(_)));
        assert!(matches!(primitives[1], Primitive::Quad(_)));
    }

    #[test]
    fn shadow_precedes_fill() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(PaintSpec {
                background: Color::WHITE,
                shadows: Shadows::from(ShadowSpec {
                    offset: LogicalPoint::new(px(1.0), px(2.0)),
                    blur: px(3.0),
                    spread: px(0.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let primitives = chunk_primitives(&h, node);
        assert!(matches!(primitives[0], Primitive::Shadow(_)));
        assert!(matches!(primitives[1], Primitive::Quad(_)));
    }

    #[test]
    fn hidden_node_paints_nothing_and_clears_chunk() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        assert!(!h.scene().is_empty());

        let patch = StylePatch {
            visible: Some(false),
            ..StylePatch::default()
        };
        let _ = h.tree.set_style_patch_for_test(node, patch);
        h.mark_paint(node);
        let _ = h.paint();
        assert!(
            h.tree
                .chunk_of(node)
                .and_then(|chunk| h.scene().chunk_primitives(chunk))
                .is_none_or(<[Primitive]>::is_empty),
            "隐藏节点不得留下任何图元"
        );
        assert!(h.scene().is_empty(), "隐藏之后场景里不应还有任何内容");
        assert!(!h.damage.finish(frame()).full);
    }

    #[test]
    fn hiding_a_container_hides_its_children() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let container = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("挂载容器");
        let child = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("挂载子节点");
        layout_all(&mut h.tree);
        let _ = h.paint();
        assert!(!h.scene().is_empty(), "初始状态两者都画出来");

        let _ = h.tree.set_style_patch_for_test(
            container,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        h.mark_paint(container);
        let _ = h.paint();
        assert!(
            h.scene().is_empty(),
            "容器隐藏后子控件也必须消失（旧的『只隐藏自身』会留下子控件）"
        );
        let _ = child;
    }
    #[test]
    fn own_clip_brackets_the_node_content() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(60.0, 20.0);
        style.clip = Clip::Bounds;
        let clipped = NodeBuilder::boxed()
            .style(style)
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("挂载");
        let mut canvas = crate::paint::canvas::Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(200.0),
            px(200.0),
        ));
        canvas.push_quad(crate::paint::primitive::Quad {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(200.0), px(200.0)),
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: crate::paint::color::Color::WHITE,
                border: None,
            },
        });
        let child = NodeBuilder::canvas(canvas)
            .style(fixed_style(60.0, 20.0))
            .build(&mut h.tree, clipped)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();

        let own_chain = h
            .scene()
            .chunk_chain(h.tree.chunk_of(clipped).expect("自身 chunk"));
        assert!(
            h.tree.chains().chain_clip(own_chain).is_none(),
            "自身 clip 不得裁剪自身 chunk 的内容"
        );
        assert!(
            chunk_primitives(&h, clipped)
                .iter()
                .any(|primitive| matches!(primitive, Primitive::Quad(_))),
            "自身内容必须留在自身 chunk 里"
        );

        let child_chain = h
            .scene()
            .chunk_chain(h.tree.chunk_of(child).expect("child chunk"));
        assert!(
            chunk_primitives(&h, child)
                .iter()
                .any(|primitive| matches!(primitive, Primitive::Canvas(_))),
            "Canvas 内容必须留在子 chunk 里"
        );
        let clip = h.tree.chains().chain_clip(child_chain);
        assert!(!clip.is_none(), "子节点 chunk 的 chain 必须带父节点 clip");
        assert_eq!(
            h.tree
                .chains()
                .clip_node_value(clip)
                .expect("clip 节点存在")
                .rect,
            h.tree.get(clipped).expect("容器").layout().bounds,
            "chain 的 clip = 父节点的 padding box"
        );
    }

    #[test]
    fn clip_brackets_chunk_and_subtree() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let clipped = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("挂载");
        let child = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, clipped)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let chain = h
            .scene()
            .chunk_chain(h.tree.chunk_of(child).expect("child chunk"));
        let clip = h.tree.chains().chain_clip(chain);
        assert!(!clip.is_none(), "子 chunk 的 chain 必须带容器 clip");
        assert_eq!(
            h.tree
                .chains()
                .clip_node_value(clip)
                .expect("clip 节点存在")
                .rect,
            h.tree.get(clipped).expect("容器").layout().bounds,
            "chain 的 clip = 容器 padding box"
        );
        assert!(
            chunk_primitives(&h, child)
                .iter()
                .any(|primitive| matches!(primitive, Primitive::Quad(_))),
            "子 chunk 只携带自身内容，clip 走 chain"
        );
    }

    #[test]
    fn chunk_is_reused_when_reusable() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let before = chunk_primitives(&h, node);
        let report = h.paint();
        assert_eq!(report.rebuilt, 0, "全部可复用");
        assert_eq!(chunk_primitives(&h, node), before);
    }

    #[test]
    fn canvas_and_geometry_emit_primitives() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let canvas = NodeBuilder::canvas(Canvas::new(LogicalRect::new(
            px(0.0),
            px(0.0),
            px(10.0),
            px(10.0),
        )))
        .style(fixed_style(10.0, 10.0))
        .build(&mut h.tree, root)
        .expect("挂载");
        let geometry = NodeBuilder::geometry(GeometryId::for_test(0, 1))
            .style(fixed_style(10.0, 10.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        assert!(matches!(
            chunk_primitives(&h, canvas).first(),
            Some(Primitive::Canvas(_))
        ));
        assert!(matches!(
            chunk_primitives(&h, geometry).first(),
            Some(Primitive::Geometry(_))
        ));
    }

    fn canvas_with_local_quad(bounds: LogicalRect, quad: LogicalRect) -> Canvas {
        let mut canvas = Canvas::new(bounds);
        canvas.push_quad(Quad {
            bounds: quad,
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::WHITE,
                border: None,
            },
        });
        canvas
    }

    fn canvas_draw(harness: &Harness, node: NodeId) -> CanvasDraw {
        chunk_primitives(harness, node)
            .into_iter()
            .find_map(|primitive| match primitive {
                Primitive::Canvas(draw) => Some(draw),
                _ => None,
            })
            .expect("chunk 里有 Canvas 图元")
    }

    fn encoded_instance_rects(harness: &Harness) -> Vec<[f32; 4]> {
        let mut encoder = InstanceEncoder::new();
        let buffer = encoder
            .encode(
                harness.scene(),
                harness.scale,
                ColorResolver,
                &GeometryStore::new(),
            )
            .expect("编码");
        buffer.instance_rects().collect()
    }

    fn only_instance_rect(harness: &Harness) -> [f32; 4] {
        let rects = encoded_instance_rects(harness);
        assert_eq!(rects.len(), 1, "只应有一个内容图元：{rects:?}");
        rects[0]
    }

    fn quad_bounds(primitives: &[Primitive]) -> LogicalRect {
        primitives
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => Some(quad.bounds),
                _ => None,
            })
            .expect("图元里有 Quad")
    }

    #[test]
    fn canvas_content_is_node_local_and_the_engine_adds_the_node_offset() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let local = LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0));
        let node = NodeBuilder::canvas(canvas_with_local_quad(local, local))
            .style(fixed_style(10.0, 10.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(40.0), px(24.0), px(10.0), px(10.0)),
        );

        let _ = h.paint();
        let draw = canvas_draw(&h, node);
        assert_eq!(
            draw.offset,
            LogicalPoint::new(px(40.0), px(24.0)),
            "Canvas 内容的偏移 = 节点内容原点（屏幕坐标）"
        );
        assert_eq!(draw.bounds(), local, "Canvas 自身 bounds 保持节点局部坐标");
        assert_eq!(
            quad_bounds(draw.primitives()),
            local,
            "内部图元不得被引擎改写"
        );
        assert_eq!(
            only_instance_rect(&h),
            [40.0, 24.0, 10.0, 10.0],
            "编码结果 = 节点局部坐标 + 节点屏幕偏移"
        );

        let stable = h.paint();
        assert_eq!(stable.rebuilt, 0, "稳定帧不得重建 Canvas 的 chunk");
    }

    #[test]
    fn a_moved_canvas_node_follows_the_new_position_and_damages_old_and_new_extents() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let local = LogicalRect::new(px(0.0), px(0.0), px(60.0), px(40.0));
        let node = NodeBuilder::canvas(canvas_with_local_quad(local, local))
            .style(fixed_style(60.0, 40.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(20.0), px(10.0), px(60.0), px(40.0)),
        );
        let _ = h.paint();
        assert_eq!(only_instance_rect(&h), [20.0, 10.0, 60.0, 40.0]);

        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(200.0), px(150.0), px(60.0), px(40.0)),
        );
        h.mark_paint(node);
        let report = h.paint();
        assert!(report.rebuilt >= 1, "移动必须重建 Canvas 的 chunk");
        assert_eq!(
            canvas_draw(&h, node).offset,
            LogicalPoint::new(px(200.0), px(150.0))
        );
        assert_eq!(only_instance_rect(&h), [200.0, 150.0, 60.0, 40.0]);

        let damage = h.damage.rects().to_vec();
        for corner in [
            DeviceRect::new(dp(20), dp(10), dp(21), dp(11)),
            DeviceRect::new(dp(79), dp(49), dp(80), dp(50)),
            DeviceRect::new(dp(200), dp(150), dp(201), dp(151)),
            DeviceRect::new(dp(259), dp(189), dp(260), dp(190)),
        ] {
            assert!(
                damage_covers(&damage, corner),
                "damage 必须覆盖旧位置 ∪ 新位置：{damage:?}"
            );
        }
    }

    #[test]
    fn a_layout_change_invalidates_a_cached_canvas_chunk_on_the_first_frame() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let local = LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0));
        let node = NodeBuilder::canvas(canvas_with_local_quad(local, local))
            .style(fixed_style(10.0, 10.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(10.0), px(10.0), px(10.0), px(10.0)),
        );
        let _ = h.paint();
        assert_eq!(only_instance_rect(&h), [10.0, 10.0, 10.0, 10.0]);

        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(90.0), px(70.0), px(10.0), px(10.0)),
        );
        h.mark_paint(node);
        let report = h.paint();
        assert!(
            report.rebuilt >= 1,
            "布局位置变化必须让 Canvas 的复用失效（否则沿用旧坐标）"
        );
        assert_eq!(
            canvas_draw(&h, node).offset,
            LogicalPoint::new(px(90.0), px(70.0)),
            "布局变化后的首帧必须用新位置"
        );
        assert_eq!(only_instance_rect(&h), [90.0, 70.0, 10.0, 10.0]);
    }

    #[test]
    fn an_ancestor_scroll_bakes_the_canvas_content_exactly_once() {
        use crate::{
            interaction::{ScrollAxes, ScrollSlot},
            math::LogicalSize,
        };

        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("container");
        let local = LogicalRect::new(px(0.0), px(0.0), px(20.0), px(10.0));
        let node = NodeBuilder::canvas(canvas_with_local_quad(local, local))
            .layout_override(LogicalRect::new(px(0.0), px(30.0), px(20.0), px(10.0)))
            .build(&mut h.tree, container)
            .expect("canvas");
        h.tree
            .ensure_interaction(container)
            .expect("interaction")
            .scroll = Some(ScrollSlot {
            offset: LogicalPoint::new(px(0.0), px(30.0)),
            content: LogicalSize::new(px(100.0), px(400.0)),
            axes: ScrollAxes::Vertical,
            line_height: px(48.0),
        });
        h.tree.note_scroll_container(container);
        layout_all(&mut h.tree);
        set_layout(
            &mut h.tree,
            container,
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
        );
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(0.0), px(30.0), px(20.0), px(10.0)),
        );

        let _ = h.paint();
        assert_eq!(
            canvas_draw(&h, node).offset,
            LogicalPoint::new(px(0.0), px(30.0)),
            "滚动层内容必须烘焙在未滚动的内容坐标（滚动位移交给层合成，不再重烘焙）"
        );
        assert_eq!(only_instance_rect(&h), [0.0, 30.0, 20.0, 10.0]);
        let layer = {
            let layers = h.tree.layers().ops();
            assert_eq!(layers.len(), 1, "screen-baked 滚动内容必须产出一条滚动层");
            layers[0].clone()
        };
        assert_ne!(layer.scroll, 0, "滚动层必须绑定滚动槽位");
        let chunk = h.tree.chunk_of(node).expect("canvas chunk");
        let version = h.tree.chunks.chunk_payload(chunk);
        let palette = h.tree.chains().palette_payload();
        let words = crate::render::layer::layer_composite_words(
            &layer,
            Some(&palette),
            &[[0.0, 0.0], [0.0, -30.0]],
            [0, 0],
            1.0,
        );
        assert_eq!(
            &words[16..18],
            &[0.0, -30.0],
            "滚动偏移只进层合成 tx/ty（滚动 30 ⇒ ty=-30）"
        );

        h.tree.scroll_slot_mut(container).expect("slot").offset =
            LogicalPoint::new(px(0.0), px(10.0));
        let _ = h.paint();
        assert_eq!(
            canvas_draw(&h, node).offset,
            LogicalPoint::new(px(0.0), px(30.0)),
            "滚动变化不得重烘焙 screen-baked 内容"
        );
        assert_eq!(only_instance_rect(&h), [0.0, 30.0, 20.0, 10.0]);
        assert_eq!(
            h.tree.chunks.chunk_payload(chunk),
            version,
            "滚动变化不得重画层 target 内容"
        );
    }

    #[test]
    fn nested_canvases_accumulate_their_offsets() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let inner = canvas_with_local_quad(
            LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)),
            LogicalRect::new(px(1.0), px(2.0), px(4.0), px(4.0)),
        );
        let mut outer = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(20.0)));
        outer.push_primitive(Primitive::Canvas(CanvasDraw {
            canvas: Arc::new(inner),
            offset: LogicalPoint::new(px(5.0), px(7.0)),
        }));
        let node = NodeBuilder::canvas(outer)
            .style(fixed_style(40.0, 20.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(100.0), px(50.0), px(40.0), px(20.0)),
        );

        let _ = h.paint();
        assert_eq!(
            only_instance_rect(&h),
            [106.0, 59.0, 4.0, 4.0],
            "节点偏移 + 嵌套画布局部偏移必须叠加"
        );
    }

    #[test]
    fn a_rebuilt_canvas_damages_the_previous_content_extent() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let large = LogicalRect::new(px(0.0), px(0.0), px(90.0), px(60.0));
        let node = NodeBuilder::canvas(canvas_with_local_quad(large, large))
            .style(fixed_style(20.0, 20.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(50.0), px(40.0), px(20.0), px(20.0)),
        );
        let _ = h.paint();
        assert_eq!(only_instance_rect(&h), [50.0, 40.0, 90.0, 60.0]);

        let small = LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0));
        assert!(
            h.tree
                .set_canvas(node, canvas_with_local_quad(small, small)),
            "Canvas 内容必须替换成功"
        );
        h.mark_paint(node);
        let _ = h.paint();
        assert_eq!(only_instance_rect(&h), [50.0, 40.0, 20.0, 20.0]);

        let damage = h.damage.rects().to_vec();
        assert!(
            damage_covers(&damage, DeviceRect::new(dp(139), dp(99), dp(140), dp(100))),
            "收缩后的 damage 必须覆盖旧内容的右下角：{damage:?}"
        );
    }

    #[test]
    fn a_canvas_with_content_outside_its_declared_bounds_damages_the_actual_content() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let declared = LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0));
        let overflowing = LogicalRect::new(px(40.0), px(0.0), px(30.0), px(20.0));
        let node = NodeBuilder::canvas(canvas_with_local_quad(declared, overflowing))
            .style(fixed_style(20.0, 20.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(50.0), px(40.0), px(20.0), px(20.0)),
        );
        let _ = h.paint();
        let old_extent = painted_bounds(&h, node);
        assert!(
            old_extent.max().x >= px(120.0),
            "Canvas 的 extent 必须并集内部图元的实际外延（声明 bounds 只有 20 宽）：{old_extent:?}"
        );

        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(200.0), px(40.0), px(20.0), px(20.0)),
        );
        h.mark_paint(node);
        let report = h.paint();
        assert!(!report.damage.full);
        let new_extent = painted_bounds(&h, node);
        let damage = h.damage.rects().to_vec();
        assert_damage_covers_extent(&damage, old_extent, "越界内容旧位置");
        assert_damage_covers_extent(&damage, new_extent, "越界内容新位置");
    }

    fn register_span_geometry(store: &mut GeometryStore, bounds: LogicalRect) -> GeometryId {
        let points = [
            [0.0f32, 0.0, -1.0],
            [bounds.size.width.value(), 0.0, -1.0],
            [0.0, bounds.size.height.value(), -1.0],
        ];
        let vertex_bytes: Vec<u8> = points
            .iter()
            .flat_map(|point| point.iter().flat_map(|value| value.to_ne_bytes()))
            .collect();
        store
            .insert(GeometryDesc {
                vertex_bytes: bytes::Bytes::from(vertex_bytes),
                index_bytes: bytes::Bytes::from_static(&[0u8, 0, 1, 0, 2, 0]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds,
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册几何")
    }

    fn mount_clipped_canvas(
        h: &mut Harness,
        canvas: Canvas,
        bounds: LogicalRect,
    ) -> (NodeId, NodeId) {
        let root = h.tree.root();
        let size = |bounds: LogicalRect| {
            fixed_style(bounds.size.width.value(), bounds.size.height.value())
        };
        let mut style = size(bounds);
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("裁剪容器");
        let node = NodeBuilder::canvas(canvas)
            .style(size(bounds))
            .build(&mut h.tree, container)
            .expect("画布");
        set_layout(&mut h.tree, container, bounds);
        set_layout(&mut h.tree, node, bounds);
        (container, node)
    }

    fn chain_clip_rect(h: &Harness, node: NodeId) -> LogicalRect {
        let chain = h
            .scene()
            .chunk_chain(h.tree.chunk_of(node).expect("chunk 存在"));
        let clip = h.tree.chains().chain_clip(chain);
        h.tree
            .chains()
            .clip_node_value(clip)
            .expect("chain 必须带 clip")
            .rect
    }

    #[test]
    fn a_canvas_clip_tightens_a_huge_geometry_extent_to_the_canvas_box() {
        let mut h = Harness::new();
        let id = register_span_geometry(
            &mut h.geometry,
            LogicalRect::new(px(0.0), px(0.0), px(10_000.0), px(5_000.0)),
        );
        let canvas_rect = LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0));
        let mut canvas = Canvas::new(canvas_rect);
        canvas.push_geometry(GeometryDraw {
            id,
            transform: Transform::IDENTITY,
            color: Color::WHITE,
            range: crate::paint::geometry::FULL_INDEX_RANGE,
        });
        let node_box = LogicalRect::new(px(40.0), px(30.0), px(200.0), px(100.0));
        let (container, node) = mount_clipped_canvas(&mut h, canvas, node_box);
        let report = h.paint();
        assert!(
            !report.damage.full,
            "裁剪后的巨大 Geometry damage 不得把帧升级为 Full：{:?}",
            h.damage.rects()
        );
        let clip = h.scale.to_covering_device_rect(node_box);
        assert_damage_covers_extent(h.damage.rects(), node_box, "画布可见盒");
        assert!(
            h.damage
                .rects()
                .iter()
                .all(|rect| rect.intersect(clip) == *rect),
            "damage 必须被容器 clip 收紧到画布盒：{:?}",
            h.damage.rects()
        );
        assert_eq!(
            chain_clip_rect(&h, node),
            LogicalRect::from_origin_size(node_box.origin, node_box.size),
            "GPU 侧裁剪由子 canvas chunk 的 chain clip 表达"
        );
        assert_eq!(h.tree.chunk_count(container), 0, "裁剪容器自身没有内容");
    }

    #[test]
    fn a_scaled_geometry_inside_a_clip_stays_clipped_and_damage_local() {
        let mut h = Harness::new();
        let id = register_span_geometry(
            &mut h.geometry,
            LogicalRect::new(px(0.0), px(0.0), px(10_000.0), px(5_000.0)),
        );
        let canvas_rect = LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0));
        let mut canvas = Canvas::new(canvas_rect);
        canvas.push_geometry(GeometryDraw {
            id,
            transform: Transform::scale(2.0, 2.0),
            color: Color::WHITE,
            range: crate::paint::geometry::FULL_INDEX_RANGE,
        });
        let node_box = LogicalRect::new(px(40.0), px(30.0), px(200.0), px(100.0));
        let (_container, node) = mount_clipped_canvas(&mut h, canvas, node_box);
        let report = h.paint();
        assert!(!report.damage.full, "transform+clip 不得升级 Full");
        let clip = h.scale.to_covering_device_rect(node_box);
        assert!(
            h.damage
                .rects()
                .iter()
                .all(|rect| rect.intersect(clip) == *rect),
            "damage 必须被 clip 收紧：{:?}",
            h.damage.rects()
        );
        assert_eq!(
            chain_clip_rect(&h, node),
            LogicalRect::from_origin_size(node_box.origin, node_box.size)
        );
    }

    #[test]
    fn a_zoomed_map_style_canvas_redraw_stays_local() {
        let mut h = Harness::new();
        let id = register_span_geometry(
            &mut h.geometry,
            LogicalRect::new(px(0.0), px(0.0), px(20_000.0), px(10_000.0)),
        );
        let canvas_rect = LogicalRect::new(px(0.0), px(0.0), px(200.0), px(100.0));
        let mut canvas = Canvas::new(canvas_rect);
        canvas.push_quad(Quad {
            bounds: canvas_rect,
            corner_radius: [px(0.0); 4],
            paint: QuadPaint::Solid {
                fill: Color::WHITE,
                border: None,
            },
        });
        canvas.push_geometry(GeometryDraw {
            id,
            transform: Transform::scale(2.0, 2.0),
            color: Color::WHITE,
            range: crate::paint::geometry::FULL_INDEX_RANGE,
        });
        let node_box = LogicalRect::new(px(40.0), px(30.0), px(200.0), px(100.0));
        let (_container, node) = mount_clipped_canvas(&mut h, canvas, node_box);

        let report = h.paint();
        assert!(
            !report.damage.full,
            "地图风格画布（大 AABB + clip + zoom）首绘不得整帧：{:?}",
            h.damage.rects()
        );
        assert_damage_covers_extent(h.damage.rects(), node_box, "地图画布节点盒");

        h.mark_paint(node);
        let report = h.paint_incremental(&[node]);
        assert!(
            !report.damage.full,
            "地图 hover/pan/zoom/tick 重建 chunk 的增量帧不得整帧：{:?}",
            h.damage.rects()
        );
    }

    #[test]
    fn a_geometry_draw_range_narrows_the_canvas_content_extent() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let id = h
            .geometry
            .insert(long_geometry(4096 + 10))
            .expect("注册几何");
        let snapshot = h.geometry.snapshot_arc(id).expect("几何快照");
        assert!(snapshot.chunks().len() >= 2, "前置：几何必须切成多块");
        let chunk0 = snapshot.chunk(0).expect("块 0").bounds;
        let all = snapshot
            .chunks()
            .iter()
            .fold(LogicalRect::default(), |bounds, meta| {
                bounds.union(meta.bounds)
            });
        assert!(
            chunk0.max().y < all.max().y,
            "前置：块 0 的 AABB 必须小于整体：{chunk0:?} vs {all:?}"
        );

        let canvas_rect = LogicalRect::new(px(0.0), px(0.0), px(200.0), px(200.0));
        let canvas_with = |range: std::ops::Range<u32>| {
            let mut canvas = Canvas::new(canvas_rect);
            canvas.push_geometry(GeometryDraw {
                id,
                transform: Transform::IDENTITY,
                color: Color::WHITE,
                range,
            });
            canvas
        };
        let full = NodeBuilder::canvas(canvas_with(crate::paint::geometry::FULL_INDEX_RANGE))
            .style(fixed_style(8.0, 8.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        let ranged = NodeBuilder::canvas(canvas_with(0..4096))
            .style(fixed_style(8.0, 8.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        let node_box = LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0));
        set_layout(&mut h.tree, full, node_box);
        set_layout(&mut h.tree, ranged, node_box);

        let _ = h.paint();
        assert_eq!(
            painted_bounds(&h, ranged),
            chunk0,
            "range 未命中的块不得计入 Canvas extent"
        );
        assert_eq!(
            painted_bounds(&h, full),
            all,
            "全 range 的 extent 必须并集所有绘制块"
        );
    }

    #[test]
    fn a_layout_only_geometry_move_damages_the_old_extent_and_the_new_box() {
        let mut h = Harness::new();
        let id = h.geometry.insert(long_geometry(3)).expect("注册几何");
        let root = h.tree.root();
        let node = NodeBuilder::geometry(id)
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("挂载几何节点");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(40.0), px(40.0), px(100.0), px(100.0)),
        );
        let _ = h.paint();
        let old_extent = painted_bounds(&h, node);

        let new_bounds = LogicalRect::new(px(200.0), px(120.0), px(100.0), px(100.0));
        set_layout(&mut h.tree, node, new_bounds);
        h.mark_paint(node);
        let report = h.paint();
        assert!(!report.damage.full, "几何节点只动布局不得整帧");
        let new_extent = painted_bounds(&h, node);
        assert_eq!(
            new_extent.intersect(new_bounds),
            new_bounds,
            "新 extent 必须包含新布局位置的节点盒：{new_extent:?}"
        );
        let old_box = LogicalRect::new(px(40.0), px(40.0), px(100.0), px(100.0));
        let chunk_bounds = h
            .geometry
            .snapshot_arc(id)
            .expect("几何快照")
            .chunk(0)
            .expect("块 0")
            .bounds;
        let damage = h.damage.rects().to_vec();
        assert_damage_covers_extent(&damage, old_box, "几何节点旧布局位置的装饰盒");
        assert_damage_covers_extent(&damage, new_bounds, "几何节点新布局位置的装饰盒");
        assert_damage_covers_extent(&damage, chunk_bounds, "几何块内容");
        assert!(
            old_extent.intersect(old_box) == old_box,
            "旧 extent 必须包含旧布局位置的节点盒：{old_extent:?}"
        );
    }

    #[test]
    fn canvas_content_snaps_to_physical_pixels_at_125_percent() {
        let mut h = Harness::with_scale(1.25);
        let root = h.tree.root();
        let local = LogicalRect::new(px(0.0), px(0.0), px(20.0), px(12.0));
        let node = NodeBuilder::canvas(canvas_with_local_quad(
            local,
            LogicalRect::new(px(0.5), px(0.5), px(10.0), px(6.0)),
        ))
        .style(fixed_style(20.0, 12.0))
        .build(&mut h.tree, root)
        .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(10.0), px(4.0), px(20.0), px(12.0)),
        );

        let _ = h.paint();
        let rect = only_instance_rect(&h);
        assert_eq!(
            rect,
            [13.0, 6.0, 13.0, 7.0],
            "1.25 DPR 下物理边必须取整：{rect:?}"
        );
        assert!(rect.iter().all(|value| value.fract() == 0.0));
    }

    fn register_triangle_geometry(store: &mut GeometryStore, bounds: LogicalRect) -> GeometryId {
        let points = [[0.0f32, 0.0, -1.0], [20.0, 0.0, -1.0], [0.0, 12.0, -1.0]];
        let vertex_bytes: Vec<u8> = points
            .iter()
            .flat_map(|point| point.iter().flat_map(|value| value.to_ne_bytes()))
            .collect();
        store
            .insert(GeometryDesc {
                vertex_bytes: bytes::Bytes::from(vertex_bytes),
                index_bytes: bytes::Bytes::from_static(&[0u8, 0, 1, 0, 2, 0]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds,
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册三角形几何")
    }

    fn geometry_op_bounds(harness: &Harness) -> Vec<(GeometryId, DeviceRect)> {
        let mut encoder = InstanceEncoder::new();
        let buffer = encoder
            .encode(
                harness.scene(),
                harness.scale,
                ColorResolver,
                &harness.geometry,
            )
            .expect("编码");
        buffer
            .ops()
            .iter()
            .filter_map(|op| match op {
                crate::paint::instance::FrameOp::Geometry { index, bounds, .. } => buffer
                    .geometry()
                    .get(*index as usize)
                    .map(|draw| (draw.id, *bounds)),
                crate::paint::instance::FrameOp::Instances { .. }
                | crate::paint::instance::FrameOp::GlyphRun { .. } => None,
            })
            .collect()
    }

    #[test]
    fn a_path_inside_a_canvas_keeps_local_op_bounds_at_125_percent() {
        let mut h = Harness::with_scale(1.25);
        let root = h.tree.root();
        let local = LogicalRect::new(px(0.0), px(0.0), px(20.0), px(12.0));
        let unclipped_id = register_triangle_geometry(&mut h.geometry, local);
        let mut unclipped = Canvas::new(local);
        unclipped.push_path(Path {
            bounds: local,
            geometry: unclipped_id,
            fill: Color::WHITE,
        });
        let unclipped_node = NodeBuilder::canvas(unclipped)
            .style(fixed_style(20.0, 12.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            unclipped_node,
            LogicalRect::new(px(10.0), px(4.0), px(20.0), px(12.0)),
        );

        let clipped_id = register_triangle_geometry(&mut h.geometry, local);
        let mut clipped = Canvas::new(local);
        clipped.push_path(Path {
            bounds: local,
            geometry: clipped_id,
            fill: Color::WHITE,
        });
        let _ = mount_clipped_canvas(
            &mut h,
            clipped,
            LogicalRect::new(px(300.0), px(200.0), px(20.0), px(12.0)),
        );

        let _ = h.paint();
        let bounds: ahash::HashMap<GeometryId, DeviceRect> =
            geometry_op_bounds(&h).into_iter().collect();
        let check = |id: GeometryId, expected: (i32, i32, i32, i32), label: &str| {
            let rect = bounds
                .get(&id)
                .copied()
                .expect("每条 Path 必须有一个几何 op");
            assert_eq!(
                (
                    rect.x0.value(),
                    rect.y0.value(),
                    rect.x1.value(),
                    rect.y1.value()
                ),
                expected,
                "{label}：op 可见范围必须由局部 AABB 加一次节点偏移得到（不是两次）"
            );
        };
        check(unclipped_id, (11, 4, 39, 21), "无裁剪画布");
        check(clipped_id, (374, 249, 401, 266), "带裁剪画布");
    }

    fn painted_bounds(harness: &Harness, node: NodeId) -> LogicalRect {
        harness
            .tree
            .painted_extent(node)
            .expect("已绘制节点必须记录 painted_extent")
            .layout_bounds()
    }

    fn extent_probe_points(extent: LogicalRect) -> [LogicalPoint; 5] {
        let max = extent.max();
        let center = LogicalPoint::new(
            extent.origin.x + extent.size.width / 2.0,
            extent.origin.y + extent.size.height / 2.0,
        );
        [
            LogicalPoint::new(extent.origin.x + px(0.5), extent.origin.y + px(0.5)),
            LogicalPoint::new(max.x - px(0.5), extent.origin.y + px(0.5)),
            LogicalPoint::new(extent.origin.x + px(0.5), max.y - px(0.5)),
            LogicalPoint::new(max.x - px(0.5), max.y - px(0.5)),
            center,
        ]
    }

    fn damage_has_logical_point(damage: &[DeviceRect], point: LogicalPoint) -> bool {
        let x = point.x.value().floor() as i32;
        let y = point.y.value().floor() as i32;
        damage.iter().any(|rect| {
            rect.x0.value() <= x
                && x < rect.x1.value()
                && rect.y0.value() <= y
                && y < rect.y1.value()
        })
    }

    fn assert_damage_covers_extent(damage: &[DeviceRect], extent: LogicalRect, label: &str) {
        for point in extent_probe_points(extent) {
            assert!(
                damage_has_logical_point(damage, point),
                "{label} extent {extent:?} 的角点 {point:?} 必须被 damage 覆盖：{damage:?}"
            );
        }
    }

    fn shadowed() -> PaintSpec {
        PaintSpec {
            background: Color::WHITE,
            shadows: Shadows::from(ShadowSpec {
                offset: LogicalPoint::new(px(0.0), px(8.0)),
                blur: px(10.0),
                spread: px(0.0),
                color: Color::BLACK,
            }),
            ..PaintSpec::default()
        }
    }

    #[test]
    fn moving_a_shadowed_focused_node_damages_old_and_new_painted_extents() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(40.0, 20.0))
            .paint(shadowed())
            .build(&mut h.tree, root)
            .expect("挂载");
        let _ = h.tree.set_style_patch_for_test(
            node,
            StylePatch {
                focus_ring: Some(FocusRing::new(px(2.0), px(3.0), Color::BLACK)),
                ..StylePatch::default()
            },
        );
        h.focused = Some(node);
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(20.0), px(10.0), px(40.0), px(20.0)),
        );
        let _ = h.paint();
        let old_extent = painted_bounds(&h, node);
        assert!(
            old_extent.origin.x <= px(17.0) && old_extent.origin.y <= px(7.0),
            "extent 必须包含焦点环 outset：{old_extent:?}"
        );
        assert!(
            old_extent.max().y >= px(54.0),
            "extent 必须包含阴影 blur 外溢（盒底 30 + offset 8 + pad 16）：{old_extent:?}"
        );

        let moved = LogicalRect::new(px(220.0), px(140.0), px(40.0), px(20.0));
        set_layout(&mut h.tree, node, moved);
        h.mark_paint(node);
        let report = h.paint();
        assert!(report.rebuilt >= 1, "移动必须重建 chunk");
        assert!(!report.damage.full, "局部移动不得退化为整帧");
        let new_extent = painted_bounds(&h, node);
        assert!(
            new_extent.origin.y >= px(130.0),
            "移动后 extent 必须跟着新位置更新：{new_extent:?}"
        );

        let damage = h.damage.rects().to_vec();
        assert_damage_covers_extent(&damage, old_extent, "旧");
        assert_damage_covers_extent(&damage, new_extent, "新");
    }

    #[test]
    fn moving_a_canvas_node_damages_the_previous_content_extent() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let content = LogicalRect::new(px(0.0), px(0.0), px(90.0), px(60.0));
        let node = NodeBuilder::canvas(canvas_with_local_quad(content, content))
            .style(fixed_style(20.0, 20.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(50.0), px(40.0), px(20.0), px(20.0)),
        );
        let _ = h.paint();
        let old_extent = painted_bounds(&h, node);
        assert!(
            old_extent.size.width >= px(90.0) && old_extent.size.height >= px(60.0),
            "Canvas 的 extent 必须是画布内容外延，不是节点盒：{old_extent:?}"
        );

        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(240.0), px(180.0), px(20.0), px(20.0)),
        );
        h.mark_paint(node);
        let report = h.paint();
        assert!(!report.damage.full, "Canvas 移动不得退化为整帧");
        let new_extent = painted_bounds(&h, node);
        let damage = h.damage.rects().to_vec();
        assert_damage_covers_extent(&damage, old_extent, "旧 Canvas");
        assert_damage_covers_extent(&damage, new_extent, "新 Canvas");
    }

    #[test]
    fn moving_a_geometry_transform_damages_old_and_new_chunk_extents() {
        let mut h = Harness::new();
        let id = h
            .geometry
            .insert(long_geometry(4096 + 10))
            .expect("注册几何");
        let node = mount_geometry(&mut h, id);
        let snapshot = h.geometry.snapshot_arc(id).expect("快照");
        let mut chunks = LogicalRect::default();
        for chunk in 0..snapshot.chunks().len() {
            chunks = chunks.union(snapshot.chunk(chunk as u32).expect("块").bounds);
        }
        assert!(!chunks.is_empty(), "前置：块 AABB 非空");
        let bounds = h.tree.get(node).expect("节点").layout().bounds;
        let _ = h.paint();
        let old_extent = painted_bounds(&h, node);
        assert_eq!(
            old_extent,
            bounds.union(chunks),
            "几何 extent = 节点盒 ∪ 每块 AABB"
        );

        let shift = LogicalPoint::new(px(120.0), px(80.0));
        let extra = old_extent.union(old_extent.translate(shift));
        h.tree
            .set_geometry_transform(
                node,
                crate::math::Transform::translate(shift.x, shift.y),
                extra,
            )
            .expect("设置几何变换");
        let report = h.paint();
        assert!(!report.damage.full, "几何内容移动不得退化为整帧");
        let new_extent = painted_bounds(&h, node);
        assert_eq!(
            new_extent,
            bounds.union(chunks.translate(shift)),
            "变换后的 extent 必须跟随新块 AABB"
        );
        let damage = h.damage.rects().to_vec();
        assert_damage_covers_extent(&damage, old_extent, "旧几何块");
        assert_damage_covers_extent(&damage, new_extent, "新几何块");
    }

    #[test]
    fn chunk_reuse_keeps_the_painted_extent_and_hiding_clears_it() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(30.0, 20.0))
            .paint(PaintSpec {
                background: Color::WHITE,
                shadows: Shadows::from(ShadowSpec {
                    offset: LogicalPoint::new(px(0.0), px(4.0)),
                    blur: px(8.0),
                    spread: px(0.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("挂载");
        set_layout(
            &mut h.tree,
            node,
            LogicalRect::new(px(40.0), px(30.0), px(30.0), px(20.0)),
        );
        let _ = h.paint();
        let extent = painted_bounds(&h, node);

        let stable = h.paint();
        assert_eq!(stable.rebuilt, 0, "稳定帧必须复用 chunk");
        assert_eq!(
            painted_bounds(&h, node),
            extent,
            "chunk 复用时 extent 必须保留"
        );

        let _ = h.tree.set_style_patch_for_test(
            node,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        h.mark_paint(node);
        let _ = h.paint();
        assert!(
            h.tree.painted_extent(node).is_none(),
            "hide_subtree 必须清空 extent"
        );
        let damage = h.damage.rects().to_vec();
        assert_damage_covers_extent(&damage, extent, "隐藏前的");
    }

    #[test]
    fn hiding_a_geometry_node_clears_its_chunk_extent_and_damages_it() {
        let mut h = Harness::new();
        let id = h.geometry.insert(long_geometry(3)).expect("注册几何");
        let node = mount_geometry(&mut h, id);
        let _ = h.paint();
        let extent = painted_bounds(&h, node);

        let _ = h.tree.set_style_patch_for_test(
            node,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        h.mark_paint(node);
        let report = h.paint();
        assert!(!report.damage.full, "隐藏几何节点不得退化为整帧");
        assert!(
            h.tree.painted_extent(node).is_none(),
            "隐藏几何节点必须清空 extent"
        );
        let damage = h.damage.rects().to_vec();
        assert_damage_covers_extent(&damage, extent, "隐藏的几何块");
    }

    #[test]
    fn removing_a_never_painted_node_falls_back_to_the_layout_bounds() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(30.0, 20.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        let bounds = LogicalRect::new(px(60.0), px(40.0), px(30.0), px(20.0));
        set_layout(&mut h.tree, node, bounds);
        assert!(
            h.tree.painted_extent(node).is_none(),
            "从未绘制过 ⇒ 没有 extent"
        );

        h.tree.remove(node).expect("移除");
        let _ = h.paint();
        let damage = h.damage.rects().to_vec();
        assert_damage_covers_extent(&damage, bounds, "回退的 layout.bounds");
    }

    const INITIAL_ATLAS_GENERATION: u32 = 0;

    fn canvas_with_text(content: TextContent, origin: LogicalPoint) -> Canvas {
        let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(20.0)));
        assert!(canvas.push_text(content, origin), "the recipe is recorded");
        canvas
    }

    fn mount_canvas(h: &mut Harness, canvas: Canvas) -> NodeId {
        let root = h.tree.root();
        NodeBuilder::canvas(canvas)
            .style(fixed_style(40.0, 20.0))
            .build(&mut h.tree, root)
            .expect("挂载")
    }

    #[test]
    fn canvas_text_recipes_become_glyph_runs_during_paint() {
        let mut h = Harness::new();
        let origin = LogicalPoint::new(px(3.0), px(4.0));
        let node = mount_canvas(
            &mut h,
            canvas_with_text(
                TextContent::new("ab", TextStylePatch::new(px(12.0))),
                origin,
            ),
        );
        let line = shaped_line(
            vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 1.0))],
            Vec::new(),
        );
        let generation = h.tree.canvas_generation(node).expect("canvas node");
        let atlas_generation = h
            .atlases
            .map_or(INITIAL_ATLAS_GENERATION, |atlases| atlases.mono_epoch);
        h.canvas_text.insert(
            node,
            crate::window::canvas_text::ResolvedCanvasText {
                key: crate::window::canvas_text::CanvasTextKey {
                    font_stack_version: 0,
                    canvas_generation: generation,
                    dpr_bits: 1.0_f32.to_bits(),
                    atlas_epoch: atlas_generation,
                    color_atlas_epoch: INITIAL_ATLAS_GENERATION,
                },
                lines: vec![Rc::new(line)],
                pending: false,
            },
        );
        layout_all(&mut h.tree);
        let report = h.paint();
        assert_eq!(report.unresolved_canvas_text, 0);
        let primitives = chunk_primitives(&h, node);
        let Some(Primitive::Canvas(rendered)) = primitives.first() else {
            panic!("the canvas is pushed as one primitive");
        };
        assert_eq!(
            rendered.offset,
            h.tree.get(node).expect("节点存在").layout().bounds.origin,
            "文本画布按节点屏幕原点平移，字形位置保持局部坐标"
        );
        assert!(!rendered.primitives().is_empty());
        let Some(Primitive::GlyphRun(run)) = rendered.primitives().first() else {
            panic!("the recipe is replaced by a glyph run");
        };
        assert_eq!(
            run.glyphs[0].position,
            LogicalPoint::new(origin.x + px(1.0), origin.y + px(2.0))
        );
        assert_eq!(run.color, Color::BLACK);
        assert!(
            !rendered
                .primitives()
                .iter()
                .any(|primitive| matches!(primitive, Primitive::Text(_))),
            "no unresolved recipe reaches the scene"
        );
    }

    #[test]
    fn canvas_text_recipe_draws_run_backgrounds_before_glyph_runs() {
        let mut h = Harness::new();
        let origin = LogicalPoint::new(px(3.0), px(4.0));
        let node = mount_canvas(
            &mut h,
            canvas_with_text(
                TextContent::new("ab", TextStylePatch::new(px(12.0))),
                origin,
            ),
        );
        let background = ShapedQuad {
            rect: LogicalRect::new(px(-2.0), px(0.0), px(24.0), px(16.0)),
            color: Color::WHITE,
            corner_radius: px(2.0),
        };
        let mut line = shaped_line(
            vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 1.0))],
            Vec::new(),
        );
        line.lines[0].backgrounds = vec![
            background,
            ShapedQuad {
                rect: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
                color: Color::TRANSPARENT,
                corner_radius: px(2.0),
            },
        ];
        let generation = h.tree.canvas_generation(node).expect("canvas node");
        let atlas_generation = h
            .atlases
            .map_or(INITIAL_ATLAS_GENERATION, |atlases| atlases.mono_epoch);
        h.canvas_text.insert(
            node,
            crate::window::canvas_text::ResolvedCanvasText {
                key: crate::window::canvas_text::CanvasTextKey {
                    font_stack_version: 0,
                    canvas_generation: generation,
                    dpr_bits: 1.0_f32.to_bits(),
                    atlas_epoch: atlas_generation,
                    color_atlas_epoch: INITIAL_ATLAS_GENERATION,
                },
                lines: vec![Rc::new(line)],
                pending: false,
            },
        );
        layout_all(&mut h.tree);
        let report = h.paint();
        assert_eq!(report.unresolved_canvas_text, 0);
        let primitives = chunk_primitives(&h, node);
        let Some(Primitive::Canvas(rendered)) = primitives.first() else {
            panic!("the canvas is pushed as one primitive");
        };
        let rendered_primitives = rendered.primitives();
        assert_eq!(
            rendered_primitives.len(),
            2,
            "背景 Quad + 字形 run 两条图元：{rendered_primitives:?}"
        );
        let Some(Primitive::Quad(quad)) = rendered_primitives.first() else {
            panic!("run 背景必须排在字形之前：{rendered_primitives:?}");
        };
        assert_eq!(
            quad.bounds,
            background.rect.translate(origin),
            "背景矩形必须偏移到 canvas 文本原点"
        );
        assert_eq!(
            quad.corner_radius,
            [px(2.0); 4],
            "圆角必须来自 TextBackground"
        );
        let QuadPaint::Solid { fill, border } = &quad.paint else {
            panic!("背景必须是实色 Quad");
        };
        assert_eq!(*fill, Color::WHITE);
        assert!(border.is_none());
        assert!(
            matches!(rendered_primitives.get(1), Some(Primitive::GlyphRun(_))),
            "非加速 canvas 文本路径也必须画背景，且背景在字形之前：{rendered_primitives:?}"
        );
    }

    #[test]
    fn canvas_text_recipe_draws_every_line_background_before_any_glyph_run() {
        let mut h = Harness::new();
        let origin = LogicalPoint::new(px(3.0), px(4.0));
        let node = mount_canvas(
            &mut h,
            canvas_with_text(
                TextContent::new("ab\ncd", TextStylePatch::new(px(12.0))),
                origin,
            ),
        );
        let mut line = shaped_line(
            vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 1.0))],
            Vec::new(),
        );
        line.lines[0].backgrounds = vec![ShapedQuad {
            rect: LogicalRect::new(px(-2.0), px(0.0), px(24.0), px(16.0)),
            color: Color::WHITE,
            corner_radius: px(2.0),
        }];
        let mut second = line.lines[0].clone();
        second.text_range = 3..5;
        second.line_top = px(16.0);
        second.baseline = px(28.0);
        second.items = vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 3..5, 1.0))];
        second.backgrounds = vec![ShapedQuad {
            rect: LogicalRect::new(px(-2.0), px(16.0), px(24.0), px(16.0)),
            color: Color::WHITE,
            corner_radius: px(2.0),
        }];
        line.lines.push(second);
        line.height = px(32.0);
        let generation = h.tree.canvas_generation(node).expect("canvas node");
        let atlas_generation = h
            .atlases
            .map_or(INITIAL_ATLAS_GENERATION, |atlases| atlases.mono_epoch);
        h.canvas_text.insert(
            node,
            crate::window::canvas_text::ResolvedCanvasText {
                key: crate::window::canvas_text::CanvasTextKey {
                    font_stack_version: 0,
                    canvas_generation: generation,
                    dpr_bits: 1.0_f32.to_bits(),
                    atlas_epoch: atlas_generation,
                    color_atlas_epoch: INITIAL_ATLAS_GENERATION,
                },
                lines: vec![Rc::new(line)],
                pending: false,
            },
        );
        layout_all(&mut h.tree);
        let report = h.paint();
        assert_eq!(report.unresolved_canvas_text, 0);
        let primitives = chunk_primitives(&h, node);
        let Some(Primitive::Canvas(rendered)) = primitives.first() else {
            panic!("the canvas is pushed as one primitive");
        };
        let rendered_primitives = rendered.primitives();
        assert_eq!(
            rendered_primitives.len(),
            4,
            "两行背景 + 两行字形共四条图元：{rendered_primitives:?}"
        );
        let quad_ys: Vec<LogicalPx> = rendered_primitives
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::Quad(quad) => Some(quad.bounds.origin.y),
                _ => None,
            })
            .collect();
        assert_eq!(
            quad_ys,
            vec![origin.y, origin.y + px(16.0)],
            "两行背景都必须在任何字形之前：{rendered_primitives:?}"
        );
        assert!(
            rendered_primitives[2..]
                .iter()
                .all(|primitive| matches!(primitive, Primitive::GlyphRun(_))),
            "第二行的背景不得插在第二行字形之前、第一行字形之后：{rendered_primitives:?}"
        );
    }

    #[test]
    fn an_unresolved_canvas_recipe_skips_only_its_text() {
        let mut h = Harness::new();
        let mut canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(20.0)));
        canvas.push_primitive(Primitive::Quad(crate::paint::primitive::Quad {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(4.0), px(4.0)),
            corner_radius: [LogicalPx::ZERO; 4],
            paint: crate::paint::primitive::QuadPaint::Solid {
                fill: Color::BLACK,
                border: None,
            },
        }));
        assert!(canvas.push_text(
            TextContent::new("ab", TextStylePatch::new(px(12.0))),
            LogicalPoint::ZERO
        ));
        let node = mount_canvas(&mut h, canvas);
        layout_all(&mut h.tree);
        let report = h.paint();
        assert_eq!(report.unresolved_canvas_text, 1);
        let primitives = chunk_primitives(&h, node);
        let Some(Primitive::Canvas(rendered)) = primitives.first() else {
            panic!("the canvas itself keeps painting");
        };
        assert!(
            rendered
                .primitives()
                .iter()
                .any(|primitive| matches!(primitive, Primitive::Quad(_))),
            "non-text primitives are emitted even when the text recipe is unresolved"
        );
        assert!(
            !rendered
                .primitives()
                .iter()
                .any(|primitive| matches!(primitive, Primitive::GlyphRun(_) | Primitive::Text(_))),
            "only the unresolved text recipe is skipped"
        );
    }

    #[test]
    fn a_stale_canvas_text_line_is_never_painted() {
        let mut h = Harness::new();
        let node = mount_canvas(
            &mut h,
            canvas_with_text(
                TextContent::new("ab", TextStylePatch::new(px(12.0))),
                LogicalPoint::ZERO,
            ),
        );
        let run = glyph_run_with_tile(Color::BLACK, 0..2, 1.0, glyph_tile());
        let mut line = shaped_line(vec![ShapedTextItem::GlyphRun(run)], Vec::new());
        line.atlas_generation = 2;
        line.color_atlas_generation = INITIAL_ATLAS_GENERATION;
        h.atlases = Some(crate::window::canvas_text::GlyphAtlases {
            mono_epoch: 1,
            color_epoch: INITIAL_ATLAS_GENERATION,
        });
        let generation = h.tree.canvas_generation(node).expect("canvas node");
        let atlas_generation = 1;
        h.canvas_text.insert(
            node,
            crate::window::canvas_text::ResolvedCanvasText {
                key: crate::window::canvas_text::CanvasTextKey {
                    font_stack_version: line.font_stack_version,
                    canvas_generation: generation,
                    dpr_bits: 1.0_f32.to_bits(),
                    atlas_epoch: atlas_generation,
                    color_atlas_epoch: INITIAL_ATLAS_GENERATION,
                },
                lines: vec![Rc::new(line)],
                pending: false,
            },
        );
        layout_all(&mut h.tree);
        let report = h.paint();
        assert_eq!(
            report.unresolved_canvas_text, 1,
            "a stale line must be reported instead of painted"
        );
        let primitives = chunk_primitives(&h, node);
        let Some(Primitive::Canvas(rendered)) = primitives.first() else {
            panic!("the canvas is still painted");
        };
        assert!(
            !rendered
                .primitives()
                .iter()
                .any(|primitive| matches!(primitive, Primitive::GlyphRun(_))),
            "stale UVs must never reach the scene"
        );
    }

    fn mount_text_line(h: &mut Harness, text: &'static str, mut line: ShapedLine) -> NodeId {
        line.text = smol_str::SmolStr::new_static(text);
        let root = h.tree.root();
        let node = NodeBuilder::text(text, TextStylePatch::new(px(16.0)))
            .style(fixed_style(50.0, 20.0))
            .build(&mut h.tree, root)
            .expect("text node");
        let content = TextContent::new(text, TextStylePatch::new(px(16.0)));
        assert!(h.tree.set_text_content(node, content.clone()));
        assert!(
            h.tree
                .install_text_line_for_test(node, &content, Rc::new(line), px(20.0)),
            "文本行注入"
        );
        node
    }

    fn text_line_with_generations(h: &Harness) -> (ShapedLine, u32, u32) {
        let glyph_generation = h.atlases.expect("atlases").mono_epoch;
        let color_generation = h.atlases.expect("atlases").color_epoch;
        let mut line = shaped_line(
            vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 0.0))],
            Vec::new(),
        );
        line.atlas_generation = glyph_generation;
        line.color_atlas_generation = color_generation;
        (line, glyph_generation, color_generation)
    }

    #[test]
    fn a_color_atlas_generation_change_alone_marks_text_stale() {
        let mut h = Harness::new();
        h.atlases = Some(crate::window::canvas_text::GlyphAtlases {
            mono_epoch: 1,
            color_epoch: 1,
        });
        let (line, _, _) = text_line_with_generations(&h);
        let node = mount_text_line(&mut h, "ab", line);
        layout_all(&mut h.tree);
        let painted = h.paint();
        assert!(painted.stale_text.is_empty(), "代际一致时文本可直接重绘");
        assert!(
            chunk_primitives(&h, node)
                .iter()
                .any(|primitive| matches!(primitive, Primitive::GlyphRun(_))),
            "代际一致时必须画出字形"
        );

        h.atlases = Some(crate::window::canvas_text::GlyphAtlases {
            mono_epoch: 1,
            color_epoch: 2,
        });
        h.mark_paint(node);
        let stale = h.paint();
        assert_eq!(
            stale.stale_text.as_slice(),
            &[node],
            "仅彩色代际变化也必须把文本行标 stale（否则会画旧 UV）"
        );
        assert!(!chunk_has_glyph_runs(&h, node), "stale 行不得进入 scene");
    }

    #[test]
    fn a_glyph_atlas_generation_change_alone_marks_text_stale() {
        let mut h = Harness::new();
        h.atlases = Some(crate::window::canvas_text::GlyphAtlases {
            mono_epoch: 1,
            color_epoch: 1,
        });
        let (line, _, _) = text_line_with_generations(&h);
        let node = mount_text_line(&mut h, "ab", line);
        layout_all(&mut h.tree);
        let painted = h.paint();
        assert!(painted.stale_text.is_empty());

        h.atlases = Some(crate::window::canvas_text::GlyphAtlases {
            mono_epoch: 2,
            color_epoch: 1,
        });
        h.mark_paint(node);
        let stale = h.paint();
        assert_eq!(
            stale.stale_text.as_slice(),
            &[node],
            "仅单色代际变化也必须把文本行标 stale"
        );
        assert!(!chunk_has_glyph_runs(&h, node));
    }

    const ONE_PIXEL_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    fn glyph_tile() -> crate::paint::atlas::AtlasTile {
        crate::paint::atlas::AtlasTile {
            atlas: crate::paint::atlas::AtlasKind::Glyph,
            page: 0,
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
            generation: 1,
            slot: 0,
            slot_epoch: 0,
        }
    }

    fn glyph_run(color: Color, text_range: core::ops::Range<usize>, x: f32) -> ShapedGlyphRun {
        glyph_run_with_tile(color, text_range, x, glyph_tile())
    }

    fn glyph_run_with_tile(
        color: Color,
        text_range: core::ops::Range<usize>,
        x: f32,
        tile: crate::paint::atlas::AtlasTile,
    ) -> ShapedGlyphRun {
        let quad = crate::paint::primitive::GlyphQuad::from_parts(
            LogicalPoint::new(px(x), px(2.0)),
            tile.page as u8,
            tile.atlas == crate::paint::atlas::AtlasKind::ColorGlyph,
            tile.uv(),
            8,
            8,
        );
        ShapedGlyphRun::new(color, text_range, vec![quad].into())
    }

    fn shaped_line(items: Vec<ShapedTextItem>, decorations: Vec<ShapedQuad>) -> ShapedLine {
        ShapedLine {
            text: smol_str::SmolStr::new_static("ab"),
            lines: vec![ShapedTextLine {
                text_range: 0..2,
                baseline: px(12.0),
                line_top: px(0.0),
                line_height: px(16.0),
                advance: px(20.0),
                items,
                decorations,
                backgrounds: Vec::new(),
            }],
            width: px(20.0),
            height: px(16.0),
            first_baseline: Some(px(12.0)),
            atlas_generation: INITIAL_ATLAS_GENERATION,
            color_atlas_generation: INITIAL_ATLAS_GENERATION,
            font_stack_version: 1,
            scale: DevicePixelRatio::ONE,
        }
    }

    fn shaped_line_with_backgrounds(backgrounds: Vec<ShapedQuad>) -> ShapedLine {
        let mut line = shaped_line(
            vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 0.0))],
            Vec::new(),
        );
        line.lines[0].backgrounds = backgrounds;
        line
    }

    fn spawn_text(h: &mut Harness, content: TextContent, line: ShapedLine) -> NodeId {
        let root = h.tree.root();
        let node = NodeBuilder::text(content.text.clone(), content.style.clone())
            .style(fixed_style(50.0, 20.0))
            .build(&mut h.tree, root)
            .expect("text node");
        let content_for_shaping = content.clone();
        assert!(h.tree.set_text_content(node, content), "text content");
        assert!(
            h.tree
                .install_text_line_for_test(node, &content_for_shaping, Rc::new(line), px(20.0)),
            "text line"
        );
        layout_all(&mut h.tree);
        node
    }

    fn text_origin(h: &Harness, node: NodeId) -> LogicalPoint {
        h.tree.get(node).expect("node").layout().bounds.origin
    }

    #[test]
    fn multi_run_text_encodes_each_run_with_its_color() {
        let red = Color::Srgb {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            alpha: 1.0,
        };
        let blue = Color::Srgb {
            r: 0.0,
            g: 0.0,
            b: 1.0,
            alpha: 1.0,
        };
        let green = Color::Srgb {
            r: 0.0,
            g: 1.0,
            b: 0.0,
            alpha: 1.0,
        };
        let mut h = Harness::new();
        let node = spawn_text(
            &mut h,
            TextContent::new("ab", TextStylePatch::new(px(16.0))),
            shaped_line(
                vec![
                    ShapedTextItem::GlyphRun(glyph_run(red, 0..1, 0.0)),
                    ShapedTextItem::GlyphRun(glyph_run(blue, 1..2, 8.0)),
                ],
                Vec::new(),
            ),
        );
        let report = h.paint();
        let primitives = chunk_primitives(&h, node);
        let runs: Vec<&Primitive> = primitives
            .iter()
            .filter(|primitive| matches!(primitive, Primitive::GlyphRun(_)))
            .collect();
        assert_eq!(runs.len(), 2, "每个 TextRun 一段 GlyphRun：{primitives:?}");
        let colors: Vec<Color> = runs
            .iter()
            .map(|primitive| match primitive {
                Primitive::GlyphRun(run) => run.color,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(colors, vec![red, blue], "逐 run 颜色必须分别编码");
        assert!(report.rebuilt > 0);
        assert!(h.tree.set_style_patch(
            node,
            StylePatch {
                foreground: Some(green),
                ..StylePatch::default()
            }
        ));
        h.mark_paint(node);
        let _ = h.paint();
        let colors: Vec<Color> = chunk_primitives(&h, node)
            .into_iter()
            .filter_map(|primitive| match primitive {
                Primitive::GlyphRun(run) => Some(run.color),
                _ => None,
            })
            .collect();
        assert_eq!(
            colors,
            vec![red, blue],
            "run 显式色必须优先于节点 foreground"
        );
    }

    #[test]
    fn text_decorations_are_encoded_as_quads_at_their_geometry() {
        let underline_color = Color::Srgb {
            r: 0.2,
            g: 0.4,
            b: 0.8,
            alpha: 1.0,
        };
        let strike_color = Color::Srgb {
            r: 0.8,
            g: 0.2,
            b: 0.2,
            alpha: 1.0,
        };
        let under = LogicalRect::new(px(1.0), px(14.5), px(10.0), px(1.0));
        let strike = LogicalRect::new(px(11.0), px(8.0), px(6.0), px(2.0));
        let mut h = Harness::new();
        let node = spawn_text(
            &mut h,
            TextContent::new("ab", TextStylePatch::new(px(16.0))),
            shaped_line(
                vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 0.0))],
                vec![
                    ShapedQuad {
                        rect: under,
                        color: underline_color,
                        corner_radius: LogicalPx::ZERO,
                    },
                    ShapedQuad {
                        rect: strike,
                        color: strike_color,
                        corner_radius: LogicalPx::ZERO,
                    },
                ],
            ),
        );
        let origin = text_origin(&h, node);
        let report = h.paint();
        let quads: Vec<Primitive> = chunk_primitives(&h, node)
            .into_iter()
            .filter(|primitive| matches!(primitive, Primitive::Quad(_)))
            .collect();
        assert_eq!(quads.len(), 2, "每条装饰一个 Quad：{quads:?}");
        let expected = [(under, underline_color), (strike, strike_color)];
        for (index, primitive) in quads.iter().enumerate() {
            let Primitive::Quad(quad) = primitive else {
                unreachable!()
            };
            assert_eq!(
                quad.bounds,
                expected[index].0.translate(origin),
                "装饰 Quad 的 bounds = 局部矩形 + 文本盒原点"
            );
            assert_eq!(quad.corner_radius, [LogicalPx::ZERO; 4]);
            let QuadPaint::Solid { fill, border } = &quad.paint else {
                panic!("装饰必须是实色 Quad");
            };
            assert_eq!(*fill, expected[index].1);
            assert!(border.is_none(), "装饰没有边框");
        }
        assert!(report.rebuilt > 0);
    }

    #[test]
    fn explicit_run_and_decoration_colors_beat_the_node_foreground() {
        let text_color = Color::Srgb {
            r: 0.1,
            g: 0.1,
            b: 0.1,
            alpha: 1.0,
        };
        let explicit_line = Color::Srgb {
            r: 0.9,
            g: 0.8,
            b: 0.1,
            alpha: 1.0,
        };
        let foreground = Color::Srgb {
            r: 0.0,
            g: 0.7,
            b: 0.2,
            alpha: 1.0,
        };
        let mut h = Harness::new();
        let node = spawn_text(
            &mut h,
            TextContent::new("ab", TextStylePatch::new(px(16.0)).with_color(text_color)),
            shaped_line(
                vec![ShapedTextItem::GlyphRun(glyph_run(text_color, 0..2, 0.0))],
                vec![
                    ShapedQuad {
                        rect: LogicalRect::new(px(0.0), px(14.5), px(10.0), px(1.0)),
                        color: text_color,
                        corner_radius: LogicalPx::ZERO,
                    },
                    ShapedQuad {
                        rect: LogicalRect::new(px(10.0), px(8.0), px(10.0), px(1.0)),
                        color: explicit_line,
                        corner_radius: LogicalPx::ZERO,
                    },
                ],
            ),
        );
        let decoration_fills = |h: &Harness| -> Vec<Color> {
            chunk_primitives(h, node)
                .into_iter()
                .filter_map(|primitive| match primitive {
                    Primitive::Quad(quad) => match quad.paint {
                        QuadPaint::Solid { fill, .. } => Some(fill),
                        QuadPaint::Gradient(_) => None,
                    },
                    _ => None,
                })
                .collect()
        };
        let glyph_colors = |h: &Harness| -> Vec<Color> {
            chunk_primitives(h, node)
                .into_iter()
                .filter_map(|primitive| match primitive {
                    Primitive::GlyphRun(run) => Some(run.color),
                    _ => None,
                })
                .collect()
        };

        let _ = h.paint();
        assert_eq!(decoration_fills(&h), vec![text_color, explicit_line]);
        assert_eq!(glyph_colors(&h), vec![text_color]);

        assert!(h.tree.set_style_patch(
            node,
            StylePatch {
                foreground: Some(foreground),
                ..StylePatch::default()
            }
        ));
        h.mark_paint(node);
        let _ = h.paint();
        assert_eq!(
            decoration_fills(&h),
            vec![text_color, explicit_line],
            "显式装饰线色不得被节点 foreground 覆盖"
        );
        assert_eq!(
            glyph_colors(&h),
            vec![text_color],
            "run 显式色优先于节点 foreground"
        );

        assert!(h.tree.set_style_patch(
            node,
            StylePatch {
                foreground: Some(text_color),
                ..StylePatch::default()
            }
        ));
        h.mark_paint(node);
        let _ = h.paint();
        assert_eq!(decoration_fills(&h), vec![text_color, explicit_line]);
        assert_eq!(glyph_colors(&h), vec![text_color]);
    }

    #[test]
    fn run_backgrounds_are_drawn_before_glyphs_and_ignore_foreground() {
        let background_fill = Color::Srgb {
            r: 0.8,
            g: 0.9,
            b: 1.0,
            alpha: 0.5,
        };
        let foreground = Color::Srgb {
            r: 0.0,
            g: 0.7,
            b: 0.2,
            alpha: 1.0,
        };
        let radius = px(2.0);
        let bounds = LogicalRect::new(px(-2.0), px(0.0), px(24.0), px(16.0));
        let mut h = Harness::new();
        let node = spawn_text(
            &mut h,
            TextContent::new("ab", TextStylePatch::new(px(16.0))),
            shaped_line_with_backgrounds(vec![
                ShapedQuad {
                    rect: bounds,
                    color: background_fill,
                    corner_radius: radius,
                },
                ShapedQuad {
                    rect: LogicalRect::new(px(0.0), px(0.0), px(8.0), px(8.0)),
                    color: Color::TRANSPARENT,
                    corner_radius: radius,
                },
            ]),
        );
        let origin = text_origin(&h, node);
        let _ = h.paint();
        let find_background = |primitives: &[Primitive]| {
            primitives
                .iter()
                .position(|primitive| {
                    matches!(primitive, Primitive::Quad(quad) if quad.corner_radius == [radius; 4])
                })
                .expect("背景 Quad 必须存在")
        };
        let primitives = chunk_primitives(&h, node);
        assert_eq!(
            primitives
                .iter()
                .filter(|primitive| matches!(primitive, Primitive::Quad(_)))
                .count(),
            1,
            "不可见背景（透明色）必须在 paint 前被过滤：{primitives:?}"
        );
        let background_index = find_background(&primitives);
        let glyph_index = primitives
            .iter()
            .position(|primitive| matches!(primitive, Primitive::GlyphRun(_)))
            .expect("字形必须在 chunk 里");
        assert!(
            background_index < glyph_index,
            "背景必须先于字形 push：{primitives:?}"
        );
        let Primitive::Quad(background) = &primitives[background_index] else {
            unreachable!()
        };
        assert_eq!(background.bounds, bounds.translate(origin));
        let QuadPaint::Solid { fill, border } = &background.paint else {
            panic!("背景必须是实色 Quad");
        };
        assert_eq!(*fill, background_fill);
        assert!(border.is_none(), "背景没有边框");

        assert!(h.tree.set_style_patch(
            node,
            StylePatch {
                foreground: Some(foreground),
                ..StylePatch::default()
            }
        ));
        h.mark_paint(node);
        let _ = h.paint();
        let primitives = chunk_primitives(&h, node);
        let background_index = find_background(&primitives);
        let Primitive::Quad(background) = &primitives[background_index] else {
            unreachable!()
        };
        let QuadPaint::Solid { fill, .. } = &background.paint else {
            panic!("背景必须是实色 Quad");
        };
        assert_eq!(
            *fill, background_fill,
            "StylePatch.foreground 不得覆盖 run 背景色（背景不是前景装饰）"
        );
        let glyph_colors: Vec<Color> = primitives
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::GlyphRun(run) => Some(run.color),
                _ => None,
            })
            .collect();
        assert_eq!(
            glyph_colors,
            vec![Color::BLACK],
            "run 显式色优先于节点 foreground"
        );

        assert!(h.tree.set_style_patch(
            node,
            StylePatch {
                foreground: Some(foreground),
                opacity: Some(0.5),
                ..StylePatch::default()
            }
        ));
        h.mark_paint(node);
        let _ = h.paint();
        let primitives = chunk_primitives(&h, node);
        let background_index = find_background(&primitives);
        let Primitive::Quad(background) = &primitives[background_index] else {
            unreachable!()
        };
        let QuadPaint::Solid { fill, .. } = &background.paint else {
            panic!("背景必须是实色 Quad");
        };
        assert_eq!(
            *fill,
            group_faded(&h, node, background_fill, 0.5),
            "组 opacity 必须照乘到 run 背景色（背景不被 foreground 覆盖，但 opacity 是组级属性）"
        );
        assert_eq!(group_alpha_total(&h, node, 0.5), 0.5);
        let glyph_colors: Vec<Color> = primitives
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::GlyphRun(run) => Some(run.color),
                _ => None,
            })
            .collect();
        assert_eq!(
            glyph_colors,
            vec![group_faded(&h, node, Color::BLACK, 0.5)],
            "组 opacity 同时照乘到字形色"
        );
    }

    #[test]
    fn placeholder_line_draws_run_backgrounds() {
        for (placeholder_color, expect_glyphs) in
            [(Color::BLACK, true), (Color::TRANSPARENT, false)]
        {
            let mut h = Harness::new();
            let root = h.tree.root();
            let text_style = TextStylePatch::new(px(16.0));
            let spec = crate::text_edit::EditableSpec {
                role: crate::a11y::A11yRole::TextInput,
                label: smol_str::SmolStr::new_static(""),
                placeholder: smol_str::SmolStr::new_static("hint"),
                multiline: false,
                masked: false,
                readonly: false,
                max_length: None,
                submit: None,
                text_style: text_style.clone(),
                caret_color: Color::BLACK,
                selection_color: Color::BLACK,
                placeholder_color: Some(placeholder_color),
                composition_color: Color::BLACK,
            };
            let node = NodeBuilder::editable_text(spec)
                .style(fixed_style(40.0, 20.0))
                .build(&mut h.tree, root)
                .expect("可编辑文本节点");
            let content = TextContent::new("", text_style.clone());
            assert!(h.tree.set_text_content(node, content.clone()));
            let main_line = crate::text::ShapedLine::empty(
                smol_str::SmolStr::new_static(""),
                INITIAL_ATLAS_GENERATION,
                INITIAL_ATLAS_GENERATION,
                1,
                DevicePixelRatio::ONE,
            );
            assert!(h.tree.install_text_line_for_test(
                node,
                &content,
                Rc::new(main_line),
                px(40.0)
            ));
            let placeholder_content = TextContent::new("hint", text_style);
            let placeholder_shaped =
                std::sync::Arc::new(crate::text::shape::ShapedText::blank_for_text_test(
                    placeholder_content.text.clone(),
                    crate::text::ResolvedTextStyle::resolve(&placeholder_content.style),
                ));
            let placeholder_line = shaped_line_with_backgrounds(vec![ShapedQuad {
                rect: LogicalRect::new(px(-2.0), px(0.0), px(24.0), px(16.0)),
                color: Color::WHITE,
                corner_radius: px(2.0),
            }]);
            {
                let editable = h.tree.editable_mut(node).expect("可编辑槽位");
                assert!(
                    editable.ensure_placeholder(placeholder_content, placeholder_shaped),
                    "占位符行必须被接受"
                );
                editable.set_placeholder_line(Rc::new(placeholder_line), px(40.0));
            }
            layout_all(&mut h.tree);
            let report = h.paint();
            assert!(report.rebuilt > 0);
            let primitives = chunk_primitives(&h, node);
            let background_index = primitives
                .iter()
                .position(|primitive| {
                    matches!(primitive, Primitive::Quad(quad) if quad.corner_radius == [px(2.0); 4])
                })
                .unwrap_or_else(|| {
                    panic!("占位符行的 run 背景必须画出（placeholder_color={placeholder_color:?}）：{primitives:?}")
                });
            let glyph_index = primitives
                .iter()
                .position(|primitive| matches!(primitive, Primitive::GlyphRun(_)));
            if expect_glyphs {
                let glyph_index = glyph_index.expect("占位符字形必须画出");
                assert!(
                    background_index < glyph_index,
                    "占位符背景必须先于占位符字形：{primitives:?}"
                );
            } else {
                assert!(
                    glyph_index.is_none(),
                    "占位符文字色全透明时不得产字形：{primitives:?}"
                );
                assert_eq!(
                    background_index + 1,
                    primitives.len(),
                    "占位符文字色全透明时背景仍必须画（背景不得被字形颜色短路跳过）：{primitives:?}"
                );
            }
        }
    }

    #[test]
    fn inline_box_quad_paint_uses_the_landing_rect() {
        let fill = Color::Srgb {
            r: 0.1,
            g: 0.1,
            b: 0.1,
            alpha: 1.0,
        };
        let spec = |id: u64, index: usize, paint: Option<InlineBoxPaint>| InlineBoxSpec {
            id,
            index,
            size: crate::math::LogicalSize::new(px(12.0), px(12.0)),
            baseline: None,
            align: InlineAlign::Baseline,
            paint,
        };
        let content = TextContent::new("a b", TextStylePatch::new(px(16.0))).with_inline_boxes([
            spec(
                7,
                1,
                Some(InlineBoxPaint::Quad {
                    color: fill,
                    corner_radius: [px(2.0), px(3.0), px(4.0), px(5.0)],
                }),
            ),
            spec(8, 2, None),
        ]);
        let boxes = [
            ShapedInlineBox {
                id: 7,
                rect: LogicalRect::new(px(4.0), px(0.0), px(12.0), px(12.0)),
                baseline: None,
            },
            ShapedInlineBox {
                id: 8,
                rect: LogicalRect::new(px(20.0), px(0.0), px(12.0), px(12.0)),
                baseline: None,
            },
        ];
        let mut h = Harness::new();
        let node = spawn_text(
            &mut h,
            content,
            shaped_line(
                vec![
                    ShapedTextItem::InlineBox(boxes[0]),
                    ShapedTextItem::InlineBox(boxes[1]),
                ],
                Vec::new(),
            ),
        );
        let origin = text_origin(&h, node);
        let _ = h.paint();
        let quads: Vec<Primitive> = chunk_primitives(&h, node)
            .into_iter()
            .filter(|primitive| matches!(primitive, Primitive::Quad(_)))
            .collect();
        assert_eq!(quads.len(), 1, "只有 paint = Some 的行内盒绘制：{quads:?}");
        let Primitive::Quad(quad) = &quads[0] else {
            unreachable!()
        };
        assert_eq!(quad.bounds, boxes[0].rect.translate(origin));
        assert_eq!(quad.corner_radius, [px(2.0), px(3.0), px(4.0), px(5.0)]);
    }

    #[test]
    fn inline_box_image_paint_resolves_tiles_and_skips_missing_resources() {
        let mut resources = crate::resources::ResourceCache::with_page_for_test((16, 16));
        let image = resources
            .insert(ONE_PIXEL_PNG)
            .expect("1×1 PNG 必须解码成功");
        let spec = |id: u64, paint: InlineBoxPaint| InlineBoxSpec {
            id,
            index: 1,
            size: crate::math::LogicalSize::new(px(8.0), px(8.0)),
            baseline: None,
            align: InlineAlign::Baseline,
            paint: Some(paint),
        };
        let content = TextContent::new("a b", TextStylePatch::new(px(16.0))).with_inline_boxes([
            spec(
                5,
                InlineBoxPaint::Image {
                    resource: image.id(),
                    modulation: Color::WHITE,
                },
            ),
            spec(
                6,
                InlineBoxPaint::Image {
                    resource: crate::resources::ResourceId::for_test(99, 1),
                    modulation: Color::WHITE,
                },
            ),
        ]);
        let boxes = [
            ShapedInlineBox {
                id: 5,
                rect: LogicalRect::new(px(2.0), px(1.0), px(8.0), px(8.0)),
                baseline: None,
            },
            ShapedInlineBox {
                id: 6,
                rect: LogicalRect::new(px(14.0), px(1.0), px(8.0), px(8.0)),
                baseline: None,
            },
        ];
        let mut h = Harness::new();
        let expected = image
            .variant_for(&resources, crate::math::DeviceSize::new(dp(8), dp(8)))
            .expect("位图的原生变体恒可用");
        h.resources = Some(resources);
        let node = spawn_text(
            &mut h,
            content,
            shaped_line(
                vec![
                    ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 0.0)),
                    ShapedTextItem::InlineBox(boxes[0]),
                    ShapedTextItem::InlineBox(boxes[1]),
                ],
                Vec::new(),
            ),
        );
        let origin = text_origin(&h, node);
        let report = h.paint();
        let images: Vec<Primitive> = chunk_primitives(&h, node)
            .into_iter()
            .filter(|primitive| matches!(primitive, Primitive::Image(_)))
            .collect();
        assert_eq!(images.len(), 1, "只有已加载的资源绘制：{images:?}");
        let Primitive::Image(primed) = &images[0] else {
            unreachable!()
        };
        assert_eq!(primed.tile, expected, "tile 必须来自 ResourceImage");
        assert_eq!(primed.bounds, boxes[0].rect.translate(origin));
        assert_eq!(primed.modulation, Color::WHITE);
        assert_eq!(report.skipped_inline_images.as_slice(), &[6]);

        let mut cache = h.resources.take().expect("resources");
        assert!(cache.unload(image.id()));
        h.resources = Some(cache);
        h.mark_paint(node);
        let report = h.paint();
        assert!(
            chunk_primitives(&h, node)
                .iter()
                .all(|primitive| !matches!(primitive, Primitive::Image(_))),
            "资源卸载后不得编码旧 tile"
        );
        assert_eq!(
            report.skipped_inline_images.as_slice(),
            &[5, 6],
            "已卸载 + 未加载的图片都要可观测"
        );
    }

    #[test]
    fn geometry_node_transform_reaches_the_primitive() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let geometry = NodeBuilder::geometry(GeometryId::for_test(0, 1))
            .style(fixed_style(10.0, 10.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        h.tree
            .set_geometry_transform(
                geometry,
                crate::math::Transform::translate(px(4.0), px(6.0)),
                crate::math::LogicalRect::default(),
            )
            .expect("几何节点");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let Some(Primitive::Geometry(draw)) = chunk_primitives(&h, geometry).first().cloned()
        else {
            panic!("必须产生一条几何绘制");
        };
        assert_eq!(
            draw.transform,
            crate::math::Transform::translate(px(4.0), px(6.0)),
            "节点级几何的 transform 必须是 setter 写入的那个"
        );
        let boxed = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .build(&mut h.tree, root)
            .expect("挂载");
        assert!(matches!(
            h.tree.set_geometry_transform(
                boxed,
                crate::math::Transform::IDENTITY,
                crate::math::LogicalRect::default()
            ),
            Err(crate::error::EngineError::StaleNode { .. })
        ));
    }

    #[test]
    fn clip_key_mismatch_after_resize_or_reparent() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let clipped = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("挂载");
        let child = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, clipped)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let first_rect = chain_clip_rect(&h, child);
        let primitives_before = chunk_primitives(&h, child);
        set_layout(
            &mut h.tree,
            clipped,
            LogicalRect::new(px(0.0), px(0.0), px(60.0), px(60.0)),
        );
        let report = h.paint();
        assert!(report.rebuilt > 0, "clip 容器尺寸变化必须触发重建");
        let second_rect = chain_clip_rect(&h, child);
        assert_ne!(first_rect, second_rect, "chain 的 clip 矩形必须随容器更新");
        assert_eq!(
            second_rect,
            LogicalRect::new(px(0.0), px(0.0), px(60.0), px(60.0)),
            "chain 的 clip = 容器新的 padding box"
        );
        assert_eq!(
            chunk_primitives(&h, child),
            primitives_before,
            "clip 只影响 chain，不改图元字节"
        );
    }

    #[test]
    fn reparent_under_clip_forces_rebuild() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let clipped = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("挂载");
        let child = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let chunk = h.tree.chunk_of(child).expect("child chunk");
        assert!(
            h.tree
                .chains()
                .chain_clip(h.scene().chunk_chain(chunk))
                .is_none(),
            "初始不在 clip 子树里"
        );
        h.tree.append_child(clipped, child).expect("重挂");
        let report = h.paint();
        assert!(report.rebuilt > 0, "重挂到 clip 容器必须触发重建");
        assert_eq!(
            chain_clip_rect(&h, child),
            h.tree.get(clipped).expect("容器").layout().bounds,
            "chain 的 clip = 新父容器的 padding box"
        );
    }

    #[test]
    fn zero_size_clip_still_pushes_and_empties_damage() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let clipped = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("挂载");
        let child = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, clipped)
            .expect("挂载");
        layout_all(&mut h.tree);
        set_layout(&mut h.tree, clipped, LogicalRect::default());
        let report = h.paint();

        assert!(
            h.tree
                .chunk_of(child)
                .and_then(|chunk| h.scene().chunk_primitives(chunk))
                .is_none_or(<[Primitive]>::is_empty),
            "空 padding box 完全裁剪子树：不得生成图元（B1 在 CPU 侧直接剔除）"
        );
        assert_eq!(report.damage.rects, 0, "空 clip 内的 damage 必须被裁空");
        assert!(!report.damage.full);
    }

    #[test]
    fn transparent_gradient_emits_nothing() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let _node = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(PaintSpec {
                gradient: Some(Gradient {
                    from: Color::TRANSPARENT,
                    to: Color::TRANSPARENT,
                    kind: GradientKind::Vertical,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let report = h.paint();
        assert_eq!(report.rebuilt, 0, "全透明渐变不产生像素");
        assert_eq!(report.damage.rects, 0);
    }

    fn nest_clips(h: &mut Harness, depth: usize) -> NodeId {
        let root = h.tree.root();
        let mut parent = root;
        let mut containers = Vec::with_capacity(depth);
        for _ in 0..depth {
            let mut style = fixed_style(100.0, 100.0);
            style.clip = Clip::Bounds;
            parent = NodeBuilder::boxed()
                .style(style)
                .build(&mut h.tree, parent)
                .expect("挂载");
            containers.push(parent);
        }
        let leaf = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, parent)
            .expect("叶子");
        layout_all(&mut h.tree);
        for (level, container) in containers.iter().enumerate() {
            let offset = px((level as f32) * 2.0);
            set_layout(
                &mut h.tree,
                *container,
                LogicalRect::new(offset, offset, px(20.0), px(20.0)),
            );
        }
        set_layout(
            &mut h.tree,
            leaf,
            LogicalRect::new(px(10.0), px(10.0), px(10.0), px(10.0)),
        );
        leaf
    }

    fn clip_rect_at_level(depth: usize) -> LogicalRect {
        let offset = px((depth as f32) * 2.0);
        LogicalRect::new(offset, offset, px(20.0), px(20.0))
    }

    fn leaf_clip_depth(h: &Harness, leaf: NodeId) -> u8 {
        let chain = h
            .scene()
            .chunk_chain(h.tree.chunk_of(leaf).expect("叶子 chunk"));
        h.tree
            .chains()
            .clip_depth(h.tree.chains().chain_clip(chain))
    }

    #[test]
    fn clip_depth_at_limit_is_allowed() {
        let mut h = Harness::new();
        let limit = usize::from(crate::render::chain::MAX_CLIP_DEPTH);
        let leaf = nest_clips(&mut h, limit);
        let _ = h.paint();
        assert_eq!(
            leaf_clip_depth(&h, leaf),
            crate::render::chain::MAX_CLIP_DEPTH,
            "恰好达到上限的 clip 链必须被允许"
        );
        assert_eq!(
            chain_clip_rect(&h, leaf),
            clip_rect_at_level(limit - 1),
            "最内层 clip 是本层容器的 padding box"
        );
    }

    #[test]
    fn empty_clipping_containers_do_not_consume_clip_depth() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let limit = usize::from(crate::render::chain::MAX_CLIP_DEPTH);
        let mut parent = root;
        let mut clips = Vec::with_capacity(limit);
        for _ in 0..limit {
            let mut style = fixed_style(100.0, 100.0);
            style.clip = Clip::Bounds;
            parent = NodeBuilder::boxed()
                .style(style)
                .build(&mut h.tree, parent)
                .expect("挂载");
            clips.push(parent);
            parent = NodeBuilder::boxed()
                .style(fixed_style(100.0, 100.0))
                .build(&mut h.tree, parent)
                .expect("不裁剪的容器");
        }
        let leaf = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, parent)
            .expect("叶子");
        layout_all(&mut h.tree);
        for (level, container) in clips.iter().enumerate() {
            let offset = px((level as f32) * 2.0);
            set_layout(
                &mut h.tree,
                *container,
                LogicalRect::new(offset, offset, px(20.0), px(20.0)),
            );
        }
        let _ = h.paint();
        assert_eq!(
            leaf_clip_depth(&h, leaf),
            crate::render::chain::MAX_CLIP_DEPTH,
            "不裁剪的容器不得占用 clip 深度"
        );
        assert_eq!(
            chain_clip_rect(&h, leaf),
            clip_rect_at_level(limit - 1),
            "未发生折叠：最内 clip 仍是最后一层容器"
        );
    }

    #[test]
    fn clip_depth_over_limit_folds_instead_of_failing() {
        let mut h = Harness::new();
        let limit = usize::from(crate::render::chain::MAX_CLIP_DEPTH);
        let leaf = nest_clips(&mut h, limit + 1);
        let report = h.paint();
        assert!(report.rebuilt > 0, "折叠后必须仍能绘制");
        assert_eq!(
            leaf_clip_depth(&h, leaf),
            crate::render::chain::MAX_CLIP_DEPTH,
            "折叠后 chain 的 clip 深度不得超过上限"
        );
        let expected = clip_rect_at_level(limit - 1).intersect(clip_rect_at_level(limit));
        let chain = h
            .scene()
            .chunk_chain(h.tree.chunk_of(leaf).expect("叶子 chunk"));
        let clip = h.tree.chains().chain_clip(chain);
        let node = h
            .tree
            .chains()
            .clip_node_value(clip)
            .expect("最内 clip 存在");
        assert_eq!(node.rect, expected, "最内 clip 必须是超限那层的交集");
        assert_eq!(node.corner_radius, [0.0; 4], "折叠时半径清零");
    }

    fn chunk_version(h: &Harness, chunk: ChunkId) -> std::sync::Arc<[Primitive]> {
        h.scene().chunk_payload(chunk).expect("chunk")
    }

    fn rendered_state(
        h: &Harness,
    ) -> (
        Vec<(NodeId, Vec<Primitive>, u32)>,
        Vec<NodeId>,
        Vec<crate::render::delta::ScrollSlotPaint>,
    ) {
        let ids = h.tree.dfs_ids();
        let mut chunks = Vec::new();
        let mut chunk_nodes = ahash::HashMap::default();
        for id in ids {
            let Some(chunk) = h.tree.chunk_of(id) else {
                continue;
            };
            chunk_nodes.insert(chunk, id);
            let primitives = h
                .scene()
                .chunk_primitives(chunk)
                .map_or_else(Vec::new, <[Primitive]>::to_vec);
            chunks.push((id, primitives, h.scene().chunk_scroll(chunk)));
        }
        let drawn_order: Vec<NodeId> = h
            .order
            .iter()
            .filter(|chunk| {
                h.scene()
                    .chunk_primitives(**chunk)
                    .is_some_and(|primitives| !primitives.is_empty())
            })
            .filter_map(|chunk| chunk_nodes.get(chunk).copied())
            .collect();
        (chunks, drawn_order, h.scroll_slots.clone())
    }

    #[test]
    fn incremental_only_visits_the_dirty_closure() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let container = NodeBuilder::boxed()
            .style(fixed_style(200.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("container");
        let left = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(20.0)))
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("left");
        let right = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(60.0), px(0.0), px(40.0), px(20.0)))
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("right");
        let sibling = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(40.0), px(40.0), px(20.0)))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("sibling");
        layout_all(&mut h.tree);

        let first = h.paint();
        assert_eq!(first.rebuilt, 4, "四个有图元的节点首帧都要建 chunk");
        let order_before = h.order.clone();
        let counters_before = h.tree.paint_counters();

        h.mark_paint(left);
        let report = h.paint_incremental(&[left]);
        assert_eq!(report.rebuilt, 1, "只有变化节点重建 chunk");
        let counters = h.tree.paint_counters();
        assert_eq!(
            counters.visited_nodes, 1,
            "访问数 = 脏节点自身（祖先上下文由 PaintCtx 快照提供，不再走 root DFS）"
        );
        assert!(
            counters.visited_nodes < h.tree.len(),
            "访问数必须小于树规模（真实负载下远小于）：{} vs {}",
            counters.visited_nodes,
            h.tree.len()
        );
        assert_eq!(
            counters.full_frames, counters_before.full_frames,
            "增量帧不得退化为全量"
        );
        assert_eq!(
            counters.incremental_frames,
            counters_before.incremental_frames + 1
        );
        assert_eq!(
            counters.order_rebuilds, counters_before.order_rebuilds,
            "没有 chunk 成员变化 ⇒ 不得重建绘制序"
        );
        assert_eq!(h.order, order_before, "增量路径不得改绘制序");
        assert_eq!(h.scene().order(), order_before.as_slice());
        #[cfg(feature = "test-support")]
        {
            let log = &report.log.chunks;
            assert!(log.iter().any(|entry| entry.node == left));
            assert!(
                !log.iter().any(|entry| entry.node == right),
                "未变化的兄弟不得被访问：{log:?}"
            );
            assert!(
                !log.iter().any(|entry| entry.node == sibling),
                "无关子树不得被访问：{log:?}"
            );
        }
    }

    #[test]
    fn incremental_repaints_the_subtree_after_a_clip_context_change() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("container");
        let child = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)))
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("child");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let old_rect = chain_clip_rect(&h, child);

        let new_box = LogicalRect::new(px(4.0), px(6.0), px(70.0), px(80.0));
        set_layout(&mut h.tree, container, new_box);
        let mut changed = fixed_style(100.0, 100.0);
        changed.clip = Clip::Rounded([px(3.0); 4]);
        h.tree.set_style(container, changed).expect("container");

        let report = h.paint_incremental_work();
        assert!(report.rebuilt >= 1, "clip 上下文变化必须重建子树 chunk");
        let chain = h
            .scene()
            .chunk_chain(h.tree.chunk_of(child).expect("child chunk"));
        let clip = h.tree.chains().chain_clip(chain);
        let node = h
            .tree
            .chains()
            .clip_node_value(clip)
            .expect("新 chain 必须带 clip 节点");
        assert_ne!(node.rect, old_rect, "clip 矩形必须随容器布局更新");
        assert_eq!(node.rect, new_box, "chain 的 clip = 容器新的 padding box");
        assert_eq!(
            node.corner_radius, [3.0; 4],
            "圆角必须写进 chain 的 clip 节点"
        );
    }

    #[test]
    fn incremental_hides_the_whole_subtree() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let container = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("container");
        let child = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)))
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("child");
        layout_all(&mut h.tree);
        let _ = h.paint();
        assert!(!h.scene().is_empty());
        let container_chunk = h.tree.chunk_of(container).expect("chunk");
        let child_chunk = h.tree.chunk_of(child).expect("chunk");
        let order_before = h.order.clone();

        h.tree.set_style_patch_for_test(
            container,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        h.mark_paint(container);
        let report = h.paint_incremental(&[container]);
        assert!(report.rebuilt >= 2, "整棵子树都要清空");
        assert!(report.damage.rects > 0, "隐藏必须产生重绘 damage");
        assert!(h.scene().is_empty(), "隐藏之后场景里不应还有任何内容");
        assert!(
            h.scene()
                .chunk_primitives(container_chunk)
                .is_some_and(<[Primitive]>::is_empty),
            "容器 chunk 必须被清空（保留分配）"
        );
        assert!(
            h.scene()
                .chunk_primitives(child_chunk)
                .is_some_and(<[Primitive]>::is_empty),
            "子节点 chunk 也必须被清空（hide_subtree 递归）"
        );
        assert_eq!(h.order, order_before, "隐藏不改变绘制序成员");
    }

    #[test]
    fn incremental_new_chunk_is_spliced_into_the_order() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("node");
        layout_all(&mut h.tree);
        h.tree.set_style_patch_for_test(
            node,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        let _ = h.paint();
        assert!(
            h.tree.chunk_of(node).is_none(),
            "隐藏节点不得在首帧分配 chunk"
        );
        assert!(h.order.is_empty(), "隐藏节点不进绘制序");

        h.tree.set_style_patch_for_test(
            node,
            StylePatch {
                visible: Some(true),
                ..StylePatch::default()
            },
        );
        h.mark_paint(node);
        let counters_before = h.tree.paint_counters();
        let report = h.paint_incremental(&[node]);
        assert_eq!(report.rebuilt, 1);
        let chunk = h.tree.chunk_of(node).expect("重新显示必须新建 chunk");
        assert_eq!(h.order, vec![chunk], "splice 后的绘制序必须包含新 chunk");
        assert_eq!(h.scene().order(), h.order.as_slice());
        assert!(report.order_rebuilt, "新建 chunk 必须维护绘制序");
        assert_eq!(
            h.tree.paint_counters().order_rebuilds,
            counters_before.order_rebuilds,
            "单条 splice 不得回退全量重建"
        );
        assert_eq!(
            h.tree.paint_counters().order_splice_roots,
            1,
            "锚点 splice 必须计数"
        );
        assert!(h.tree.order_matches_tree());
    }

    #[test]
    fn incremental_reuses_the_cached_scroll_slot() {
        use crate::{
            interaction::{ScrollAxes, ScrollSlot},
            math::LogicalSize,
        };

        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("container");
        let child = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(100.0), px(20.0)))
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("child");
        layout_all(&mut h.tree);
        h.tree
            .ensure_interaction(container)
            .expect("interaction")
            .scroll = Some(ScrollSlot {
            offset: LogicalPoint::ZERO,
            content: LogicalSize::new(px(100.0), px(400.0)),
            axes: ScrollAxes::Vertical,
            line_height: px(48.0),
        });
        h.tree.note_scroll_container(container);
        let first = h.paint();
        assert!(first.rebuilt >= 2);
        assert_eq!(h.scroll_slots.len(), 2, "哨兵 + 一个滚动槽");
        let child_chunk = h.tree.chunk_of(child).expect("child chunk");
        assert_eq!(h.scene().chunk_scroll(child_chunk), 1, "chunk 登记槽位 1");

        h.tree.scroll_slot_mut(container).expect("slot").offset =
            LogicalPoint::new(px(0.0), px(30.0));
        h.mark_paint(child);
        let report = h.paint_incremental(&[child]);
        assert_eq!(report.rebuilt, 1, "只有脏节点重建");
        assert_eq!(h.scroll_slots.len(), 2, "增量路径不得重排 / 追加槽位");
        assert_eq!(
            h.scroll_slots[1].offset,
            LogicalPoint::ZERO,
            "增量路径不得改写烘焙基准（基准只由同步滚动偏移的那一帧推进）"
        );
        assert_eq!(h.scene().chunk_scroll(child_chunk), 1, "槽号不得改变");
    }

    #[test]
    fn incremental_and_full_paths_produce_the_same_scene() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut clip_style = fixed_style(100.0, 100.0);
        clip_style.clip = Clip::Bounds;
        let clip_container = NodeBuilder::boxed()
            .style(clip_style)
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("clip container");
        let inner = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)))
            .paint(with_white())
            .build(&mut h.tree, clip_container)
            .expect("inner");
        let _sibling = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(50.0), px(40.0), px(20.0)))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("sibling");
        let hider = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(60.0), px(50.0), px(40.0), px(20.0)))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("hider");
        layout_all(&mut h.tree);
        let mut first = h.paint();
        assert!(first.rebuilt >= 4);

        let resize = crate::node::tree::LayoutBox {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(60.0), px(60.0)),
            border: crate::math::LogicalEdges::ZERO,
        };
        let _ = h.tree.set_layout_for_test(clip_container, resize);
        h.tree.set_style_patch_for_test(
            hider,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        h.mark_dirty(&[clip_container, hider, inner]);
        let _ = h.paint_incremental(&[clip_container, hider, inner]);
        let incremental = rendered_state(&h);

        let ids = h.tree.dfs_ids();
        h.mark_dirty(&ids);
        first = h.paint();
        assert!(first.rebuilt >= 4, "全量重放必须重建全部有图元的节点");
        let full = rendered_state(&h);

        assert_eq!(
            incremental.0.len(),
            full.0.len(),
            "chunk 集合（按节点归一化）必须一致"
        );
        assert_eq!(incremental, full, "增量与全量产物必须逐字段一致");
    }

    fn long_geometry(triangles: u32) -> crate::paint::geometry::GeometryDesc {
        use crate::paint::geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology};
        let mut vertex_bytes = Vec::with_capacity(triangles as usize * 36);
        let mut index_bytes = Vec::with_capacity(triangles as usize * 6);
        for triangle in 0..triangles {
            let base = (triangle * 3) as u16;
            let x = (triangle % 64) as f32;
            let y = (triangle / 64) as f32;
            for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
                vertex_bytes.extend_from_slice(&(x + dx).to_ne_bytes());
                vertex_bytes.extend_from_slice(&(y + dy).to_ne_bytes());
                vertex_bytes.extend_from_slice(&(-1.0f32).to_ne_bytes());
            }
            for index in [base, base + 1, base + 2] {
                index_bytes.extend_from_slice(&index.to_ne_bytes());
            }
        }
        GeometryDesc {
            vertex_bytes: bytes::Bytes::from(vertex_bytes),
            index_bytes: bytes::Bytes::from(index_bytes),
            vertex_stride: 12,
            index_type: IndexType::U16,
            topology: Topology::TriangleList,
            bounds: LogicalRect::new(px(0.0), px(0.0), px(64.0), px(100.0)),
            pipeline: GeometryPipeline::Ui,
        }
    }

    fn mount_geometry(h: &mut Harness, id: GeometryId) -> NodeId {
        let root = h.tree.root();
        let node = NodeBuilder::geometry(id)
            .style(fixed_style(100.0, 100.0))
            .build(&mut h.tree, root)
            .expect("挂载几何节点");
        layout_all(&mut h.tree);
        node
    }

    fn append_triangle(h: &mut Harness, id: GeometryId, x: f32, y: f32) {
        let snapshot = h.geometry.snapshot_arc(id).expect("已注册");
        let vertex_at = snapshot.vertex_len();
        let mut vertices = Vec::with_capacity(36);
        for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
            vertices.extend_from_slice(&(x + dx).to_ne_bytes());
            vertices.extend_from_slice(&(y + dy).to_ne_bytes());
            vertices.extend_from_slice(&(-1.0f32).to_ne_bytes());
        }
        h.geometry
            .update_vertices(id, vertex_at..vertex_at + 36, &vertices)
            .expect("追加顶点");
        let index_at = snapshot.index_len();
        let base = (snapshot.vertex_len() / 12) as u16;
        let indices = [base, base + 1, base + 2];
        let mut bytes = Vec::with_capacity(6);
        for index in indices {
            bytes.extend_from_slice(&index.to_ne_bytes());
        }
        h.geometry
            .update_indices(id, index_at..index_at + 6, &bytes)
            .expect("追加索引");
    }

    #[test]
    fn geometry_node_gets_one_clipped_chunk_per_block_in_order() {
        let mut h = Harness::new();
        let id = h
            .geometry
            .insert(long_geometry(4096 + 10))
            .expect("注册两块几何");
        let root = h.tree.root();
        let mut style = fixed_style(100.0, 100.0);
        style.clip = Clip::Bounds;
        let container = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("裁剪容器");
        let node = NodeBuilder::geometry(id)
            .style(fixed_style(100.0, 100.0))
            .build(&mut h.tree, container)
            .expect("挂载几何节点");
        layout_all(&mut h.tree);
        h.paint();

        assert_eq!(h.tree.chunk_count(node), 2, "两块 = 两条块 chunk");
        let first = h.tree.chunk_at(node, 0).expect("块 0 chunk");
        let second = h.tree.chunk_at(node, 1).expect("块 1 chunk");
        assert_eq!(h.scene().chunk_geometry(first), Some((id, 0)));
        assert_eq!(h.scene().chunk_geometry(second), Some((id, 1)));
        assert_eq!(
            h.order,
            vec![first, second],
            "块间绘制序 = 块序，两条 chunk 相邻"
        );

        let clip_rect = h.tree.get(container).expect("容器").layout().bounds;
        for chunk in [first, second] {
            let chain = h.scene().chunk_chain(chunk);
            let clip = h.tree.chains().chain_clip(chain);
            assert!(!clip.is_none(), "块 chunk 的 chain 必须带容器 clip");
            assert_eq!(
                h.tree
                    .chains()
                    .clip_node_value(clip)
                    .expect("clip 节点存在")
                    .rect,
                clip_rect,
                "chain 的 clip = 容器 padding box"
            );
            assert_eq!(
                h.scene()
                    .chunk_primitives(chunk)
                    .expect("chunk 活着")
                    .iter()
                    .filter(|primitive| matches!(primitive, Primitive::Geometry(_)))
                    .count(),
                1,
                "每条块 chunk 恰好一条几何绘制"
            );
        }
        let ranges: Vec<std::ops::Range<u32>> = [first, second]
            .iter()
            .map(|chunk| {
                let primitives = h.scene().chunk_primitives(*chunk).expect("chunk 活着");
                match primitives
                    .iter()
                    .find(|primitive| matches!(primitive, Primitive::Geometry(_)))
                {
                    Some(Primitive::Geometry(draw)) => draw.range.clone(),
                    _ => panic!("块 chunk 必须有几何绘制"),
                }
            })
            .collect();
        assert_eq!(
            ranges,
            vec![
                0..crate::paint::geometry::GEOMETRY_CHUNK_INDICES,
                12288..12318
            ],
            "块 chunk 只携带本块的索引区间（尾块按实际索引数）"
        );
    }

    #[test]
    fn geometry_truncation_damages_only_the_removed_chunk_bounds() {
        let mut h = Harness::new();
        let id = h
            .geometry
            .insert(long_geometry(4096 + 10))
            .expect("注册两块几何");
        let node = mount_geometry(&mut h, id);
        h.paint();
        let old_tail = h
            .geometry
            .snapshot_arc(id)
            .expect("快照")
            .chunk(1)
            .expect("块 1")
            .bounds;
        assert!(
            old_tail.origin.y >= px(64.0),
            "尾块的旧 AABB 必须在块的 y 段上：{old_tail:?}"
        );

        let update = h
            .geometry
            .truncate(id, 4096 * 3, crate::paint::geometry::GEOMETRY_CHUNK_INDICES)
            .expect("截断成一块");
        assert!(
            !update.damaged.is_empty(),
            "被移除的块必须有 store 级 damage"
        );
        h.tree.mark_geometry_updated(id);
        let report = h.paint_incremental(&[node]);

        assert!(
            !report.damage.full,
            "块级 range 收缩是局部 damage，不得退化为整帧"
        );
        assert_eq!(h.tree.chunk_count(node), 1, "截断后只剩一条块 chunk");
        let rects = h.damage.rects();
        let hits = |x: i32, y: i32| {
            rects.iter().any(|rect| {
                rect.x0.value() <= x
                    && x < rect.x1.value()
                    && rect.y0.value() <= y
                    && y < rect.y1.value()
            })
        };
        let probe_y = old_tail.origin.y.value() as i32;
        assert!(
            hits(1, probe_y),
            "被移除块的旧像素必须并入 damage（否则留残影）：{rects:?}"
        );
        let chunk = h.tree.chunk_at(node, 0).expect("块 0 chunk");
        let Some(Primitive::Geometry(draw)) = h
            .scene()
            .chunk_primitives(chunk)
            .expect("chunk 活着")
            .iter()
            .find(|primitive| matches!(primitive, Primitive::Geometry(_)))
        else {
            panic!("块 0 chunk 必须有几何绘制")
        };
        assert_eq!(
            draw.range,
            0..crate::paint::geometry::GEOMETRY_CHUNK_INDICES,
            "保留下来的块仍画整块"
        );
    }

    #[test]
    fn geometry_data_update_rebuilds_only_the_tail_chunk() {
        let mut h = Harness::new();
        let id = h
            .geometry
            .insert(long_geometry(4096 + 2))
            .expect("注册两块几何");
        let node = mount_geometry(&mut h, id);
        h.paint();
        let first = h.tree.chunk_at(node, 0).expect("块 0 chunk");
        let second = h.tree.chunk_at(node, 1).expect("块 1 chunk");
        let first_version = h.scene().chunk_payload(first);
        let second_version = h.scene().chunk_payload(second);

        append_triangle(&mut h, id, 100.0, 100.0);
        assert_eq!(h.tree.mark_geometry_updated(id), 1, "绑定节点被标脏");
        let report = h.paint_incremental(&[node]);

        assert_eq!(report.rebuilt, 1, "只重建尾块 chunk");
        assert_eq!(
            h.scene().chunk_payload(first),
            first_version,
            "第一块 chunk 内容版本不动（编码器整段复用）"
        );
        assert_ne!(
            h.scene().chunk_payload(second),
            second_version,
            "尾块 chunk 必须重建"
        );
        assert_eq!(h.order, vec![first, second], "增量帧不重排绘制序");
        assert!(
            report.damage.rects > 0 && !report.damage.full,
            "尾块新范围产生局部 damage（不是整帧）"
        );
    }

    #[test]
    fn geometry_data_update_damage_covers_old_and_new_block_bounds() {
        use crate::paint::geometry::{GeometryDesc, GeometryPipeline, IndexType, Topology};

        fn triangle(x: f32, y: f32) -> Vec<u8> {
            let mut bytes = Vec::with_capacity(36);
            for (dx, dy) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0)] {
                bytes.extend_from_slice(&(x + dx).to_ne_bytes());
                bytes.extend_from_slice(&(y + dy).to_ne_bytes());
                bytes.extend_from_slice(&(-1.0f32).to_ne_bytes());
            }
            bytes
        }

        let mut h = Harness::new();
        let id = h
            .geometry
            .insert(GeometryDesc {
                vertex_bytes: bytes::Bytes::from(triangle(10.0, 10.0)),
                index_bytes: bytes::Bytes::from_static(&[0, 0, 1, 0, 2, 0]),
                vertex_stride: 12,
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: LogicalRect::new(px(0.0), px(0.0), px(400.0), px(400.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册单三角形几何");
        let node = mount_geometry(&mut h, id);
        h.paint();
        assert_eq!(h.tree.chunk_count(node), 1, "单块几何只有一条块 chunk");

        h.geometry
            .update_vertices(id, 0..36, &triangle(100.0, 60.0))
            .expect("整体移动");
        assert_eq!(h.tree.mark_geometry_updated(id), 1);
        let report = h.paint_incremental(&[node]);
        assert!(!report.damage.full, "块移动是局部 damage，不得退化为整帧");
        assert_eq!(report.rebuilt, 1, "唯一块 chunk 重建");

        let rects = h.damage.rects();
        let hits = |x: i32, y: i32| {
            rects.iter().any(|rect| {
                rect.x0.value() <= x
                    && x < rect.x1.value()
                    && rect.y0.value() <= y
                    && y < rect.y1.value()
            })
        };
        assert!(hits(10, 10), "旧位置必须重画（否则留残影）：{rects:?}");
        assert!(hits(100, 60), "新位置必须重画：{rects:?}");
    }

    #[test]
    fn appending_across_the_chunk_boundary_creates_a_new_chunk_and_rebuilds_order() {
        let mut h = Harness::new();
        let id = h
            .geometry
            .insert(long_geometry(4096))
            .expect("注册单块几何");
        let node = mount_geometry(&mut h, id);
        h.paint();
        assert_eq!(h.tree.chunk_count(node), 1);
        let first = h.tree.chunk_at(node, 0).expect("块 0 chunk");
        let first_version = h.scene().chunk_payload(first);

        append_triangle(&mut h, id, 100.0, 100.0);
        h.tree.mark_geometry_updated(id);
        let report = h.paint_incremental(&[node]);

        assert_eq!(report.rebuilt, 1);
        assert_eq!(h.tree.chunk_count(node), 2, "满块后追加必须新建块 chunk");
        let second = h.tree.chunk_at(node, 1).expect("新块 chunk");
        assert_eq!(h.scene().chunk_geometry(second), Some((id, 1)));
        assert_eq!(h.order, vec![first, second], "绘制序兜底重建后包含新 chunk");
        assert_eq!(
            h.scene().chunk_payload(first),
            first_version,
            "旧块 chunk 不动"
        );
    }

    #[test]
    fn unchanged_geometry_reuses_every_block_chunk() {
        let mut h = Harness::new();
        let id = h
            .geometry
            .insert(long_geometry(4096 + 10))
            .expect("注册两块几何");
        let node = mount_geometry(&mut h, id);
        h.paint();
        let versions: Vec<Option<std::sync::Arc<[Primitive]>>> = (0..2)
            .map(|chunk| {
                let chunk = h.tree.chunk_at(node, chunk).expect("chunk");
                h.scene().chunk_payload(chunk)
            })
            .collect();

        let report = h.paint_incremental(&[]);
        assert_eq!(report.rebuilt, 0, "没有变化 ⇒ 零重建");
        for (chunk, version) in versions.iter().enumerate() {
            let chunk = h.tree.chunk_at(node, chunk).expect("chunk");
            assert_eq!(h.scene().chunk_payload(chunk).as_ref(), version.as_ref());
        }
    }

    #[test]
    fn geometry_transform_change_rebuilds_every_block_chunk() {
        let mut h = Harness::new();
        let id = h
            .geometry
            .insert(long_geometry(4096 + 10))
            .expect("注册两块几何");
        let node = mount_geometry(&mut h, id);
        h.paint();
        let transform = crate::math::Transform::translate(px(7.0), px(9.0));
        h.tree
            .set_geometry_transform(node, transform, LogicalRect::default())
            .expect("几何节点");
        let report = h.paint_incremental(&[node]);
        assert_eq!(report.rebuilt, 2, "变换烘在块 chunk 里 ⇒ 两块都要重建");
        for chunk in 0..2 {
            let chunk = h.tree.chunk_at(node, chunk).expect("chunk");
            let primitives = h.scene().chunk_primitives(chunk).expect("chunk");
            let Some(Primitive::Geometry(draw)) = primitives
                .iter()
                .find(|primitive| matches!(primitive, Primitive::Geometry(_)))
            else {
                panic!("块 {chunk:?} 必须有几何绘制");
            };
            assert_eq!(draw.transform, transform, "变换必须进每条块 chunk");
        }
    }

    #[test]
    fn group_opacity_cascades_to_decorations_and_children() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut group_style = fixed_style(100.0, 60.0);
        group_style.clip = Clip::Bounds;
        let group = NodeBuilder::boxed()
            .style(group_style)
            .paint(PaintSpec {
                corner_radius: [px(8.0); 4],
                border: Some(Border {
                    width: px(1.0),
                    color: Color::BLACK,
                }),
                gradient: Some(Gradient {
                    from: Color::WHITE,
                    to: Color::BLACK,
                    kind: GradientKind::Horizontal,
                }),
                shadows: Shadows::from(ShadowSpec {
                    offset: LogicalPoint::new(px(0.0), px(3.0)),
                    blur: px(5.0),
                    spread: px(0.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(fixed_style(40.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group)
            .expect("child");
        layout_all(&mut h.tree);

        let _ = h.paint();
        let baseline = chunk_primitives(&h, group);
        let shadow_of = |primitives: &[Primitive]| {
            primitives
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Shadow(shadow) => Some(*shadow),
                    _ => None,
                })
                .expect("group 必须有一层阴影")
        };
        assert_eq!(shadow_of(&baseline).color, Color::BLACK);

        let _ = h.tree.set_style_patch_for_test(
            group,
            StylePatch {
                opacity: Some(0.5),
                ..StylePatch::default()
            },
        );
        let _ = h.tree.set_style_patch_for_test(
            child,
            StylePatch {
                opacity: Some(0.5),
                ..StylePatch::default()
            },
        );
        let _ = h.paint_incremental_work();

        let primitives = chunk_primitives(&h, group);
        assert_eq!(
            shadow_of(&primitives).color,
            group_faded(&h, group, Color::BLACK, 0.5),
            "阴影色乘父的有效不透明度"
        );
        let gradient = primitives
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match &quad.paint {
                    QuadPaint::Gradient(gradient) => Some(*gradient),
                    QuadPaint::Solid { .. } => None,
                },
                _ => None,
            })
            .expect("渐变 quad");
        assert_eq!(gradient.from, group_faded(&h, group, Color::WHITE, 0.5));
        assert_eq!(gradient.to, group_faded(&h, group, Color::BLACK, 0.5));
        let border = primitives
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match &quad.paint {
                    QuadPaint::Solid { border, .. } => *border,
                    QuadPaint::Gradient(_) => None,
                },
                _ => None,
            })
            .expect("边框 quad");
        assert_eq!(border.color, group_faded(&h, group, Color::BLACK, 0.5));
        assert_eq!(group_alpha_total(&h, group, 0.5), 0.5, "组 α 只施加一次");

        let child_primitives = chunk_primitives(&h, child);
        assert_eq!(
            chain_clip_rect(&h, child),
            h.tree.get(group).expect("group").layout().bounds,
            "`Clip::Bounds` 的 clip 挂在子 chunk 的 chain 上（级联不改 clip 链）"
        );
        let fill = child_primitives
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match &quad.paint {
                    QuadPaint::Solid { fill, .. } => Some(*fill),
                    QuadPaint::Gradient(_) => None,
                },
                _ => None,
            })
            .expect("子节点的背景 quad");
        assert_eq!(fill, group_faded(&h, child, Color::WHITE, 0.25));
        assert_eq!(
            group_alpha_total(&h, child, 0.25),
            0.25,
            "子图元 = 父 0.5 × 子 0.5 = 0.25"
        );
    }

    #[test]
    fn group_opacity_cascades_to_text_image_focus_ring_and_geometry_colors() {
        let mut resources = crate::resources::ResourceCache::with_page_for_test((16, 16));
        let image = resources.insert(ONE_PIXEL_PNG).expect("1×1 PNG");
        let mut h = Harness::new();
        h.resources = Some(resources);
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .build(&mut h.tree, root)
            .expect("group");
        let text = NodeBuilder::text("ab", TextStylePatch::new(px(16.0)))
            .style(fixed_style(50.0, 20.0))
            .build(&mut h.tree, group)
            .expect("text");
        let content = TextContent::new("ab", TextStylePatch::new(px(16.0)));
        assert!(h.tree.set_text_content(text, content.clone()));
        assert!(
            h.tree.install_text_line_for_test(
                text,
                &content,
                Rc::new(shaped_line(
                    vec![ShapedTextItem::GlyphRun(glyph_run(Color::BLACK, 0..2, 0.0))],
                    Vec::new(),
                )),
                px(20.0),
            ),
            "文本行注入"
        );
        let image_node = NodeBuilder::image(image.id(), crate::node::image::ImageFit::Fill)
            .style(fixed_style(40.0, 40.0))
            .build(&mut h.tree, group)
            .expect("image");
        let geometry_id = h.geometry.insert(long_geometry(3)).expect("几何");
        let geometry = NodeBuilder::geometry(geometry_id)
            .style(fixed_style(30.0, 30.0))
            .build(&mut h.tree, group)
            .expect("geometry");
        let focus = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .build(&mut h.tree, group)
            .expect("focus ring");
        let _ = h.tree.set_style_patch_for_test(
            focus,
            StylePatch {
                focus_ring: Some(FocusRing::new(px(2.0), px(1.0), Color::BLACK)),
                ..StylePatch::default()
            },
        );
        layout_all(&mut h.tree);
        h.focused = Some(focus);

        let _ = h.paint();
        let text_color_of = |h: &Harness| {
            chunk_primitives(h, text)
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::GlyphRun(run) => Some(run.color),
                    _ => None,
                })
                .expect("文本 run")
        };
        let modulation_of = |h: &Harness| {
            chunk_primitives(h, image_node)
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Image(image) => Some(image.modulation),
                    _ => None,
                })
                .expect("图片图元")
        };
        let geometry_color_of = |h: &Harness| {
            chunk_primitives(h, geometry)
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Geometry(draw) => Some(draw.color),
                    _ => None,
                })
                .expect("几何图元")
        };
        let ring_border_of = |h: &Harness| {
            chunk_primitives(h, focus)
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Quad(quad) => match &quad.paint {
                        QuadPaint::Solid {
                            border: Some(border),
                            ..
                        } => Some(*border),
                        _ => None,
                    },
                    _ => None,
                })
                .expect("焦点环 quad")
        };
        assert_eq!(text_color_of(&h), Color::BLACK);
        assert_eq!(modulation_of(&h), Color::WHITE);
        assert_eq!(geometry_color_of(&h), Color::WHITE);
        assert_eq!(ring_border_of(&h).color, Color::BLACK);

        let _ = h.tree.set_style_patch_for_test(
            group,
            StylePatch {
                opacity: Some(0.5),
                ..StylePatch::default()
            },
        );
        let report = h.paint_incremental_work();
        assert!(
            report.rebuilt >= 4,
            "文本/图片/几何/焦点环四条 chunk 全部重建（实际 {}）",
            report.rebuilt
        );

        assert_eq!(
            text_color_of(&h),
            group_faded(&h, text, Color::BLACK, 0.5),
            "文本色级联"
        );
        assert_eq!(
            modulation_of(&h),
            group_faded(&h, image_node, Color::WHITE, 0.5),
            "图片调制色级联"
        );
        assert_eq!(
            geometry_color_of(&h),
            group_faded(&h, geometry, Color::WHITE, 0.5),
            "`GeometryDraw.color` 级联（与 Canvas 不同，几何色由引擎给定）"
        );
        assert_eq!(
            ring_border_of(&h).color,
            group_faded(&h, focus, Color::BLACK, 0.5),
            "焦点环边框色级联"
        );

        let settled = h.paint_incremental(&[]);
        assert_eq!(settled.rebuilt, 0, "有效不透明度不变 ⇒ 零重建");
    }

    #[test]
    fn a_group_opacity_change_rebuilds_only_that_subtree_then_settles() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group_a = NodeBuilder::boxed()
            .style(fixed_style(50.0, 50.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group a");
        let child_a = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group_a)
            .expect("child a");
        let group_b = NodeBuilder::boxed()
            .style(fixed_style(50.0, 50.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group b");
        let child_b = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group_b)
            .expect("child b");
        layout_all(&mut h.tree);

        let first = h.paint();
        assert!(first.rebuilt >= 4, "四棵都产生像素");
        let sibling_chunk = h.tree.chunk_of(group_b).expect("group b chunk");
        let sibling_version = h.scene().chunk_payload(sibling_chunk);
        let settled = h.paint();
        assert_eq!(settled.rebuilt, 0, "无变化 ⇒ 稳定帧零重建（I3）");

        let _ = h.tree.set_style_patch_for_test(
            group_a,
            StylePatch {
                opacity: Some(0.25),
                ..StylePatch::default()
            },
        );
        let report = h.paint_incremental_work();
        assert_eq!(report.rebuilt, 2, "只重建 group_a + child_a 两条 chunk");
        assert_eq!(
            h.scene().chunk_payload(sibling_chunk),
            sibling_version,
            "兄弟子树整条复用（不因别人的调光重建）"
        );

        let again = h.paint_incremental(&[]);
        assert_eq!(again.rebuilt, 0, "有效不透明度不变 ⇒ 零重建");

        let sibling_fill = chunk_primitives(&h, child_b)
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match &quad.paint {
                    QuadPaint::Solid { fill, .. } => Some(*fill),
                    QuadPaint::Gradient(_) => None,
                },
                _ => None,
            })
            .expect("child b quad");
        assert_eq!(sibling_fill, Color::WHITE, "兄弟子树保持不透明");

        let group_fill = chunk_primitives(&h, group_a)
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match &quad.paint {
                    QuadPaint::Solid { fill, .. } => Some(*fill),
                    QuadPaint::Gradient(_) => None,
                },
                _ => None,
            })
            .expect("group a quad");
        assert_eq!(group_fill, group_faded(&h, group_a, Color::WHITE, 0.25));
        assert_eq!(group_alpha_total(&h, group_a, 0.25), 0.25);
        let child_fill = chunk_primitives(&h, child_a)
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match &quad.paint {
                    QuadPaint::Solid { fill, .. } => Some(*fill),
                    QuadPaint::Gradient(_) => None,
                },
                _ => None,
            })
            .expect("child a quad");
        assert_eq!(child_fill, group_faded(&h, child_a, Color::WHITE, 0.25));
        assert_eq!(group_alpha_total(&h, child_a, 0.25), 0.25);

        let _ = h
            .tree
            .set_style_patch_for_test(group_a, StylePatch::default());
        let restored = h.paint_incremental_work();
        assert_eq!(
            restored.rebuilt, 2,
            "恢复不透明度同样必须重建 group_a + child_a"
        );
        let restored_group_fill = chunk_primitives(&h, group_a)
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match &quad.paint {
                    QuadPaint::Solid { fill, .. } => Some(*fill),
                    QuadPaint::Gradient(_) => None,
                },
                _ => None,
            })
            .expect("恢复后的 group a quad");
        assert_eq!(restored_group_fill, Color::WHITE, "组根恢复到 1.0");
        let restored_child_fill = chunk_primitives(&h, child_a)
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match &quad.paint {
                    QuadPaint::Solid { fill, .. } => Some(*fill),
                    QuadPaint::Gradient(_) => None,
                },
                _ => None,
            })
            .expect("恢复后的 child a quad");
        assert_eq!(restored_child_fill, Color::WHITE, "子节点恢复到 1.0");
        let settled_after_restore = h.paint_incremental(&[]);
        assert_eq!(
            settled_after_restore.rebuilt, 0,
            "恢复后的稳定帧零重建（I3）"
        );
    }

    #[test]
    fn a_group_fade_to_zero_damages_the_old_shadow_spill_and_the_overflowing_child() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 60.0))
            .paint(PaintSpec {
                background: Color::WHITE,
                shadows: Shadows::from(ShadowSpec {
                    offset: LogicalPoint::new(px(0.0), px(25.0)),
                    blur: px(20.0),
                    spread: px(0.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(fixed_style(42.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group)
            .expect("child");
        set_layout(
            &mut h.tree,
            group,
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(60.0)),
        );
        set_layout(
            &mut h.tree,
            child,
            LogicalRect::new(px(149.0), px(0.0), px(42.0), px(20.0)),
        );
        let _ = h.paint();

        let first = h.damage.rects().to_vec();
        let shadow_spill = DeviceRect::new(dp(0), dp(61), dp(100), dp(116));
        let overflow = DeviceRect::new(dp(149), dp(0), dp(191), dp(20));
        assert!(
            damage_covers(&first, shadow_spill),
            "首帧旧阴影必须被画到：{first:?}"
        );

        let _ = h.tree.set_style_patch_for_test(
            group,
            StylePatch {
                opacity: Some(0.0),
                ..StylePatch::default()
            },
        );
        let report = h.paint_incremental_work();
        assert!(!report.damage.full, "局部残影修复不得退化为整帧");
        let damage = h.damage.rects().to_vec();
        assert!(
            damage_covers(&damage, shadow_spill),
            "组淡出到 0 后旧阴影外溢区必须进 damage（否则屏幕残影）：{damage:?}"
        );
        assert!(
            damage_covers(&damage, overflow),
            "父盒外的子节点背景必须进 damage：{damage:?}"
        );
        let group_palette = palette_alpha_of(&h, group);
        let group_primitives_empty = h
            .tree
            .chunk_of(group)
            .and_then(|chunk| h.scene().chunk_primitives(chunk))
            .is_some_and(<[Primitive]>::is_empty);
        let child_primitives_empty = h
            .tree
            .chunk_of(child)
            .and_then(|chunk| h.scene().chunk_primitives(chunk))
            .is_some_and(<[Primitive]>::is_empty);
        if group_palette == 1.0 {
            assert!(
                group_primitives_empty,
                "组 chunk 必须保留分配但清空图元（空 chunk 留在绘制序）"
            );
            assert!(child_primitives_empty, "子 chunk 必须保留分配但清空图元");
        } else {
            assert_eq!(group_palette, 0.0, "淡出到 0 ⇒ palette α = 0");
            assert_eq!(palette_alpha_of(&h, child), 0.0, "子树同上");
            assert!(
                !group_primitives_empty && !child_primitives_empty,
                "Linear 组 α=0 仍发射（INV-A6：颜色乘 0，不丢 chunk）"
            );
        }
    }

    #[test]
    fn a_geometry_node_under_a_group_fade_stays_reusable_when_only_the_group_repaints() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 60.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group");
        let geometry_id = h.geometry.insert(long_geometry(3)).expect("几何");
        let geometry = NodeBuilder::geometry(geometry_id)
            .style(fixed_style(30.0, 30.0))
            .build(&mut h.tree, group)
            .expect("geometry");
        layout_all(&mut h.tree);
        let _ = h.tree.set_style_patch_for_test(
            group,
            StylePatch {
                opacity: Some(0.5),
                ..StylePatch::default()
            },
        );
        let _ = h.paint();
        let geometry_color = |h: &Harness| {
            chunk_primitives(h, geometry)
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Geometry(draw) => Some(draw.color),
                    _ => None,
                })
                .expect("几何图元")
        };
        assert_eq!(
            geometry_color(&h),
            Color::WHITE,
            "screen-baked 内容按 α=1 发射，组 α 只经 palette/合成施加一次"
        );
        let chunk = h.tree.chunk_at(geometry, 0).expect("块 chunk");
        let version = h.scene().chunk_payload(chunk);

        h.mark_paint(group);
        let report = h.paint_incremental(&[group]);
        assert_eq!(
            report.rebuilt, 1,
            "只有组根 chunk 重建；几何块 chunk 必须整块复用"
        );
        assert_eq!(
            h.scene().chunk_payload(chunk),
            version,
            "几何块 chunk 版本不变（I3；没有写回戳时这里会被重建）"
        );
        assert_eq!(geometry_color(&h), Color::WHITE);
    }

    #[test]
    fn a_geometry_chunk_keeps_its_colors_when_the_group_alpha_changes() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 60.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group");
        let geometry_id = h.geometry.insert(long_geometry(3)).expect("几何");
        let geometry = NodeBuilder::geometry(geometry_id)
            .style(fixed_style(30.0, 30.0))
            .build(&mut h.tree, group)
            .expect("geometry");
        layout_all(&mut h.tree);
        let _ = h.tree.set_style_patch_for_test(
            group,
            StylePatch {
                opacity: Some(0.5),
                ..StylePatch::default()
            },
        );
        let _ = h.paint();
        let geometry_color = |h: &Harness| {
            chunk_primitives(h, geometry)
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Geometry(draw) => Some(draw.color),
                    _ => None,
                })
                .expect("几何图元")
        };
        assert_eq!(
            geometry_color(&h),
            Color::WHITE,
            "screen-baked 内容按 α=1 发射，组 α 不进图元颜色"
        );
        let chunk = h.tree.chunk_at(geometry, 0).expect("块 chunk");
        let version = h.scene().chunk_payload(chunk);
        assert_eq!(
            palette_alpha_of(&h, geometry),
            0.5,
            "几何 chunk 的 effect 必须指向所在层（α 由 palette/合成施加）"
        );

        let _ = h.tree.set_style_patch_for_test(
            group,
            StylePatch {
                opacity: Some(0.25),
                ..StylePatch::default()
            },
        );
        let _ = h.paint_incremental_work();
        assert_eq!(
            h.scene().chunk_payload(chunk),
            version,
            "组 α 变化不得重发射几何 chunk（screen-baked 内容 α=1）"
        );
        assert_eq!(geometry_color(&h), Color::WHITE);
        assert_eq!(
            palette_alpha_of(&h, geometry),
            0.25,
            "组 α 只经 palette/合成施加一次"
        );
    }

    #[test]
    fn shadow_spread_expands_the_projection_box_and_the_corner_radii() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(PaintSpec {
                corner_radius: [px(8.0); 4],
                shadows: Shadows::from(ShadowSpec {
                    offset: LogicalPoint::new(px(1.0), px(2.0)),
                    blur: px(6.0),
                    spread: px(3.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let bounds = h.tree.get(node).expect("node").layout().bounds;
        let shadow = chunk_primitives(&h, node)
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Shadow(shadow) => Some(*shadow),
                _ => None,
            })
            .expect("阴影");
        assert_eq!(
            shadow.rect,
            bounds.outset(px(3.0)),
            "投影盒 = 布局盒四边外扩 spread"
        );
        assert_eq!(
            shadow.corner_radius,
            [px(11.0); 4],
            "圆角 = 原半径 + spread"
        );
        assert_eq!(shadow.blur, px(6.0), "σ 不随 spread 变");

        let negative = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(PaintSpec {
                corner_radius: [px(8.0); 4],
                shadows: Shadows::from(ShadowSpec {
                    offset: LogicalPoint::ZERO,
                    blur: px(2.0),
                    spread: px(-5.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let bounds = h.tree.get(negative).expect("node").layout().bounds;
        let shadow = chunk_primitives(&h, negative)
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::Shadow(shadow) => Some(*shadow),
                _ => None,
            })
            .expect("阴影");
        assert_eq!(shadow.rect, bounds.outset(px(-5.0)), "负 spread 收缩投影盒");
        assert_eq!(shadow.corner_radius, [px(3.0); 4], "半径随负 spread 减小");
    }

    #[test]
    fn shadow_damage_pad_is_computed_in_physical_space() {
        use crate::paint::instance::{SHADOW_PAD_SIGMAS, SHADOW_SIGMA_MIN, SHADOW_SIGMA_SCALE};

        for (factor, blur) in [(1.5f32, 0.2f32), (2.0, 0.2), (1.5, 0.0), (2.0, 0.0)] {
            let mut h = Harness::with_scale(factor);
            let root = h.tree.root();
            let node = NodeBuilder::boxed()
                .style(fixed_style(100.0, 20.0))
                .paint(PaintSpec {
                    background: Color::WHITE,
                    shadows: Shadows::from(ShadowSpec {
                        offset: LogicalPoint::ZERO,
                        blur: px(blur),
                        spread: px(0.0),
                        color: Color::BLACK,
                    }),
                    ..PaintSpec::default()
                })
                .build(&mut h.tree, root)
                .expect("挂载");
            layout_all(&mut h.tree);
            let _ = h.paint();

            let scale = DevicePixelRatio::new(factor).expect("scale");
            let physical_blur = blur * factor;
            let sigma = (physical_blur * SHADOW_SIGMA_SCALE).max(SHADOW_SIGMA_MIN);
            let pad_physical = SHADOW_PAD_SIGMAS * sigma + 1.0;

            let painted = super::painted_content(&h.tree, node, scale);
            let (shadow_rect, painted_pad) =
                painted.shadow.expect("painted_content 必须记录阴影外溢");
            assert_eq!(
                painted_pad,
                physical_px(pad_physical),
                "factor {factor} blur {blur}：shadow pad 必须是纯物理像素"
            );
            let legacy_sigma = (blur * SHADOW_SIGMA_SCALE).max(SHADOW_SIGMA_MIN);
            let legacy_pad = SHADOW_PAD_SIGMAS * legacy_sigma * factor + 1.0;
            assert_ne!(
                pad_physical, legacy_pad,
                "factor {factor} blur {blur}：新旧公式必须给出不同 pad（否则测试无法区分）"
            );

            let physical = scale.to_covering_device_rect(shadow_rect);
            let pad = pad_physical.ceil() as i32;
            let expected = DeviceRect::new(
                physical.x0 - pad,
                physical.y0 - pad,
                physical.x1 + pad,
                physical.y1 + pad,
            );
            assert_eq!(
                h.damage.rects(),
                &[expected],
                "factor {factor} blur {blur}：damage 必须覆盖 emit_shadow 的 pad 扩张范围"
            );
        }
    }

    #[test]
    fn shadow_layers_are_emitted_in_order_and_capped() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let layers: Vec<ShadowSpec> = (0..5)
            .map(|index| ShadowSpec {
                offset: LogicalPoint::new(px(0.0), px(index as f32)),
                blur: px(2.0),
                spread: px(0.0),
                color: Color::BLACK,
            })
            .collect();
        let node = NodeBuilder::boxed()
            .style(fixed_style(50.0, 20.0))
            .paint(PaintSpec {
                background: Color::WHITE,
                shadows: Shadows::new(layers),
                ..PaintSpec::default()
            })
            .build(&mut h.tree, root)
            .expect("挂载");
        layout_all(&mut h.tree);
        let _ = h.paint();
        let primitives = chunk_primitives(&h, node);
        let shadows: Vec<crate::paint::primitive::Shadow> = primitives
            .iter()
            .filter_map(|primitive| match primitive {
                Primitive::Shadow(shadow) => Some(*shadow),
                _ => None,
            })
            .collect();
        assert_eq!(shadows.len(), 4, "上限 4 层（第 5 层被构造期截断）");
        assert_eq!(
            shadows
                .iter()
                .map(|shadow| shadow.offset.y)
                .collect::<Vec<_>>(),
            vec![px(0.0), px(1.0), px(2.0), px(3.0)],
            "绘制序 = 数组序（后画的在上；截断丢弃尾部）"
        );
        let last_shadow = primitives
            .iter()
            .rposition(|primitive| matches!(primitive, Primitive::Shadow(_)))
            .expect("有阴影");
        let background = primitives
            .iter()
            .position(|primitive| matches!(primitive, Primitive::Quad(_)))
            .expect("背景 quad");
        assert!(last_shadow < background, "全部阴影层都在背景之前绘制");
    }

    #[cfg(feature = "test-support")]
    mod group_fade {
        use std::time::Duration;

        use crate::{
            interaction::{AnimatedValue, AnimationSpec, Easing},
            math::{DeviceRect, LogicalPoint, px},
            node::{builder::NodeBuilder, dependency::ReadCtx},
            paint::{
                color::Color,
                style::{PaintSpec, ShadowSpec, Shadows, Style, StylePatch},
                style_builder::StyleBuilder,
            },
            test_support::app::TestApp,
        };

        fn sized(width: f32, height: f32) -> Style {
            StyleBuilder::new().size(px(width), px(height)).build()
        }

        fn white() -> PaintSpec {
            PaintSpec {
                background: Color::WHITE,
                ..PaintSpec::default()
            }
        }

        fn floating_shell() -> PaintSpec {
            PaintSpec {
                background: Color::WHITE,
                shadows: Shadows::from(ShadowSpec {
                    offset: LogicalPoint::new(px(0.0), px(25.0)),
                    blur: px(20.0),
                    spread: px(0.0),
                    color: Color::BLACK,
                }),
                ..PaintSpec::default()
            }
        }

        fn damage_has_point(damage: &[DeviceRect], x: i32, y: i32) -> bool {
            damage.iter().any(|rect| {
                rect.x0.value() <= x
                    && x < rect.x1.value()
                    && rect.y0.value() <= y
                    && y < rect.y1.value()
            })
        }

        fn alpha_of(
            app: &TestApp,
            record: &crate::test_support::record::FrameRecord,
            node: crate::node::id::NodeId,
        ) -> Option<f32> {
            let frame = record.frame.as_ref()?;
            let recorded = frame
                .quads
                .iter()
                .find(|quad| quad.node == node)
                .map(|quad| quad.fill.to_array()[3])?;
            let window = app.window_id();
            let tree = app.app().window(window)?.tree();
            let palette = tree.chunk_of(node).map_or(1.0, |chunk| {
                let effect = tree.chunks.chunk_effect(chunk);
                if effect == crate::paint::scene::CHUNK_EFFECT_NONE {
                    1.0
                } else {
                    tree.chains().palettes().alpha(effect)
                }
            });
            Some(recorded * palette)
        }

        #[test]
        fn a_group_fade_dims_the_whole_subtree_while_the_sibling_stays_opaque() {
            let mut app = TestApp::new();
            let window = app.window_id();
            let fade = app.app_mut().transient(1.0_f32);
            let root = app.app().window(window).expect("窗口").tree().root();
            let (group, child, sibling) = {
                let tree = app.app_mut().window_mut(window).expect("窗口").tree_mut();
                let binder = fade;
                let group = NodeBuilder::boxed()
                    .style(sized(100.0, 100.0))
                    .paint(floating_shell())
                    .bind_style(move |cx: &mut ReadCtx<'_>| StylePatch {
                        opacity: Some(*cx.read_transient(&binder)),
                        ..StylePatch::default()
                    })
                    .id("group")
                    .build(tree, root)
                    .expect("group");
                let child = NodeBuilder::boxed()
                    .style(sized(40.0, 40.0))
                    .paint(white())
                    .id("child")
                    .build(tree, group)
                    .expect("child");
                let sibling = NodeBuilder::boxed()
                    .style(sized(60.0, 60.0))
                    .paint(white())
                    .id("sibling")
                    .build(tree, root)
                    .expect("sibling");
                (group, child, sibling)
            };

            let first = app.drain().expect("首帧").clone();
            assert_eq!(alpha_of(&app, &first, group), Some(1.0), "初始不透明");
            assert_eq!(alpha_of(&app, &first, child), Some(1.0));
            assert_eq!(alpha_of(&app, &first, sibling), Some(1.0));

            app.app_mut()
                .animate_values(
                    window,
                    AnimatedValue::Scalar {
                        target: fade,
                        to: 0.0,
                    },
                    &[group],
                    AnimationSpec::Tween {
                        duration: Duration::from_millis(100),
                        easing: Easing::Linear,
                    },
                )
                .expect("动画注册");
            app.advance(Duration::from_millis(50));
            let middle = app.drain().expect("淡出中帧").clone();
            let group_alpha = alpha_of(&app, &middle, group).expect("组 quad 仍在");
            let child_alpha = alpha_of(&app, &middle, child).expect("子 quad 仍在");
            assert!(
                (group_alpha - 0.5).abs() < 0.01,
                "50% 进度 ⇒ 组根 quad 半透明（实测 {group_alpha}）"
            );
            assert!(
                (child_alpha - 0.5).abs() < 0.01,
                "子节点继承组的不透明度（实测 {child_alpha}）"
            );
            assert_eq!(
                alpha_of(&app, &middle, sibling),
                Some(1.0),
                "兄弟组不受影响"
            );

            app.advance(Duration::from_millis(60));
            let done = app.drain().expect("淡出结束帧").clone();
            assert_eq!(
                alpha_of(&app, &done, group),
                Some(0.0),
                "淡到 0 后组完全透明"
            );
            assert_eq!(alpha_of(&app, &done, child), Some(0.0), "子树同上");
            assert_eq!(
                alpha_of(&app, &done, sibling),
                Some(1.0),
                "兄弟组仍然不透明"
            );

            let group_bounds = app
                .app()
                .window(window)
                .expect("窗口")
                .tree()
                .get(group)
                .expect("group")
                .layout()
                .bounds;
            let spill = LogicalPoint::new(
                group_bounds.origin.x + group_bounds.size.width * 0.5,
                group_bounds.origin.y + group_bounds.size.height + 10.0,
            );
            let (spill_x, spill_y) = (
                spill.x.value().floor() as i32,
                spill.y.value().floor() as i32,
            );
            assert!(
                !done.damage_full,
                "淡出帧不得退化为整帧（否则下面的覆盖断言没有意义）"
            );
            assert!(
                damage_has_point(&done.damage, spill_x, spill_y),
                "淡出到 0 后旧阴影外溢点 ({spill_x},{spill_y}) 必须被 damage 覆盖（否则屏幕残影）：{:?}",
                done.damage
            );
        }
    }

    fn painted_primitives(h: &Harness, node: NodeId) -> usize {
        (0..h.tree.chunk_count(node))
            .filter_map(|index| h.tree.chunk_at(node, index))
            .map(|chunk| {
                h.tree
                    .chunks
                    .chunk_primitives(chunk)
                    .map_or(0, <[Primitive]>::len)
            })
            .sum()
    }

    #[test]
    fn a_hidden_ancestor_prunes_the_painted_subtree_unless_a_descendant_revives() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let container = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("container");
        let plain = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(24.0), px(18.0))
                    .build(),
            )
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("plain");
        let revived = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(24.0))
                    .top(px(0.0))
                    .size(px(24.0), px(18.0))
                    .build(),
            )
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("revived");
        layout_all(&mut h.tree);
        h.paint();
        assert!(painted_primitives(&h, container) > 0);
        assert!(painted_primitives(&h, plain) > 0);
        assert!(painted_primitives(&h, revived) > 0);

        h.tree.set_style_patch_for_test(
            container,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        layout_all(&mut h.tree);
        h.paint();
        assert_eq!(painted_primitives(&h, container), 0, "隐藏祖先自身无图元");
        assert_eq!(painted_primitives(&h, plain), 0, "无 override 整棵剪枝");
        assert_eq!(painted_primitives(&h, revived), 0);
        assert!(
            h.tree.paint_counters().visited_nodes <= 3,
            "无 override 时全量发射必须剪掉整棵子树（visited={}）",
            h.tree.paint_counters().visited_nodes
        );

        h.tree.set_style_patch_for_test(
            revived,
            StylePatch {
                visible: Some(true),
                ..StylePatch::default()
            },
        );
        layout_all(&mut h.tree);
        h.paint();
        assert_eq!(painted_primitives(&h, container), 0, "隐藏祖先自身不得绘制");
        assert_eq!(painted_primitives(&h, plain), 0, "未复活的兄弟必须继续隐藏");
        assert!(
            painted_primitives(&h, revived) > 0,
            "显式 visible=true 的后代必须在隐藏祖先下重新绘制"
        );
    }

    #[test]
    fn incremental_paint_hides_and_revives_descendants_of_a_hidden_ancestor() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let container = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("container");
        let plain = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .size(px(24.0), px(18.0))
                    .build(),
            )
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("plain");
        let revived = NodeBuilder::boxed()
            .style(
                StyleBuilder::new()
                    .absolute()
                    .left(px(24.0))
                    .top(px(0.0))
                    .size(px(24.0), px(18.0))
                    .build(),
            )
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("revived");
        layout_all(&mut h.tree);
        h.paint();
        h.tree.set_style_patch_for_test(
            revived,
            StylePatch {
                visible: Some(true),
                ..StylePatch::default()
            },
        );
        h.paint_incremental_work();

        h.tree.set_style_patch_for_test(
            container,
            StylePatch {
                visible: Some(false),
                ..StylePatch::default()
            },
        );
        layout_all(&mut h.tree);
        h.paint_incremental_work();
        assert_eq!(painted_primitives(&h, container), 0);
        assert_eq!(painted_primitives(&h, plain), 0);
        assert!(
            painted_primitives(&h, revived) > 0,
            "增量帧里隐藏祖先下的复活后代必须保持绘制"
        );
        assert!(
            !h.tree.has_paint_work(),
            "隐藏子树处理完必须清空 PAINT 脏位"
        );
    }

    mod p1_dirty_dispatch {
        use super::*;

        fn tile(tree: &mut NodeTree, parent: NodeId, x: f32, y: f32) -> NodeId {
            NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(x), px(y), px(24.0), px(18.0)))
                .paint(with_white())
                .build(tree, parent)
                .expect("tile")
        }

        fn flat_tree(count: usize) -> (Harness, NodeId) {
            let mut h = Harness::new();
            let root = h.tree.root();
            let mut target = root;
            for index in 0..count {
                let node = tile(
                    &mut h.tree,
                    root,
                    (index % 40) as f32 * 10.0,
                    (index / 40) as f32 * 10.0,
                );
                if index == count / 2 {
                    target = node;
                }
            }
            layout_all(&mut h.tree);
            h.paint();
            (h, target)
        }

        fn color_alpha(color: Color) -> f32 {
            match color {
                Color::Srgb { alpha, .. }
                | Color::LinearSrgb { alpha, .. }
                | Color::DisplayP3 { alpha, .. }
                | Color::Oklab { alpha, .. }
                | Color::Oklch { alpha, .. } => alpha,
            }
        }

        fn quad_alpha(primitives: &[Primitive]) -> Option<f32> {
            primitives.iter().find_map(|primitive| match primitive {
                Primitive::Quad(quad) => match quad.paint {
                    QuadPaint::Solid { fill, .. } => Some(color_alpha(fill)),
                    QuadPaint::Gradient(_) => None,
                },
                _ => None,
            })
        }

        #[test]
        fn a_single_color_change_scans_one_node_regardless_of_sibling_count() {
            for count in [200usize, 10_000] {
                let (mut h, target) = flat_tree(count);
                let order_before = h.order.clone();
                let chunk = h.tree.chunk_of(target).expect("chunk");
                let version = chunk_version(&h, chunk);
                h.tree.set_style_patch_for_test(
                    target,
                    StylePatch {
                        background: Some(Color::from_rgba8([255, 0, 0, 255])),
                        ..StylePatch::default()
                    },
                );
                h.mark_paint(target);
                let report = h.paint_incremental(&[target]);
                assert_eq!(report.rebuilt, 1, "{count} 个兄弟时只能重建 1 条 chunk");
                assert!(chunk_version(&h, chunk) != version, "被改 chunk 必须重发射");
                assert_eq!(h.order, order_before, "稳定帧不得改绘制序");
                assert_eq!(h.scene().order(), order_before.as_slice());
                assert_eq!(
                    h.tree.paint_counters().visited_nodes,
                    1,
                    "{count} 个兄弟时 paint_scanned 必须恒为 1（不随兄弟数增长）"
                );
            }
        }

        #[test]
        fn a_container_opacity_change_repaints_each_descendant_once() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let container = NodeBuilder::boxed()
                .style(fixed_style(200.0, 100.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("container");
            let mut members = vec![container];
            let child = NodeBuilder::boxed()
                .style(fixed_style(40.0, 40.0))
                .paint(with_white())
                .build(&mut h.tree, container)
                .expect("child");
            members.push(child);
            let grandchild = tile(&mut h.tree, child, 0.0, 0.0);
            members.push(grandchild);
            for index in 0..3u32 {
                members.push(tile(
                    &mut h.tree,
                    container,
                    index as f32 * 30.0 + 40.0,
                    0.0,
                ));
            }
            layout_all(&mut h.tree);
            h.paint();
            let chunks: Vec<ChunkId> = members
                .iter()
                .map(|node| h.tree.chunk_of(*node).expect("chunk"))
                .collect();
            let versions: Vec<std::sync::Arc<[Primitive]>> = chunks
                .iter()
                .map(|chunk| chunk_version(&h, *chunk))
                .collect();

            h.tree.set_style_patch_for_test(
                container,
                StylePatch {
                    opacity: Some(0.5),
                    ..StylePatch::default()
                },
            );
            assert_eq!(
                h.tree.mark_subtree_paint(container),
                members.len(),
                "祖先上下文失效标记数 = 子树节点数"
            );
            let report = h.paint_incremental(&members);
            assert_eq!(
                report.rebuilt,
                members.len(),
                "改容器 opacity ⇒ 后代重发射数 = 子树节点数"
            );
            assert_eq!(
                h.tree.paint_counters().visited_nodes,
                members.len(),
                "每个脏节点恰好访问一次（祖先由 PaintCtx 快照提供）"
            );
            for (chunk, version) in chunks.iter().zip(versions) {
                assert!(
                    chunk_version(&h, *chunk) != version,
                    "所有后代 chunk 必须重发射"
                );
            }
            let alpha = quad_alpha(&chunk_primitives(&h, grandchild)).expect("grandchild quad")
                * palette_alpha_of(&h, grandchild);
            assert!(
                (alpha - 0.5).abs() < 0.02,
                "组 α 必须级联到后代（实测 {alpha}）"
            );
        }

        #[test]
        fn a_dropped_paint_mark_leaves_a_stale_chunk_until_the_bit_is_restored() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let left = tile(&mut h.tree, root, 0.0, 0.0);
            let right = tile(&mut h.tree, root, 40.0, 0.0);
            layout_all(&mut h.tree);
            h.paint();
            let before = chunk_primitives(&h, left);

            h.tree.set_style_patch_for_test(
                left,
                StylePatch {
                    background: Some(Color::from_rgba8([255, 0, 0, 255])),
                    ..StylePatch::default()
                },
            );
            assert!(h.tree.clear_paint(left), "故意丢掉 left 的 PAINT 位");
            h.mark_paint(right);
            let report = h.paint_incremental(&[right]);
            assert_eq!(report.rebuilt, 1, "只有被正确标脏的兄弟重建");
            assert_eq!(
                chunk_primitives(&h, left),
                before,
                "漏标 PAINT ⇒ 残影：旧 chunk 字节原样保留，像素门禁必须红"
            );

            h.mark_paint(left);
            h.paint_incremental(&[left]);
            let restored = chunk_primitives(&h, left);
            assert_ne!(restored, before, "补回 PAINT 位后 chunk 必须变为新颜色");
            assert!(
                quad_alpha(&restored).is_some_and(|alpha| alpha > 0.9),
                "新颜色必须真正发射进 chunk"
            );
        }

        #[test]
        fn structural_edits_splice_the_order_and_match_a_full_rebuild() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let panel = NodeBuilder::boxed()
                .style(fixed_style(200.0, 100.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("panel");
            let first = tile(&mut h.tree, panel, 0.0, 0.0);
            let second = tile(&mut h.tree, panel, 30.0, 0.0);
            let third = tile(&mut h.tree, panel, 60.0, 0.0);
            let after = tile(&mut h.tree, root, 0.0, 120.0);
            layout_all(&mut h.tree);
            h.paint();
            assert_eq!(h.order, h.full_order(), "首帧绘制序 = 全量前序");

            let extra = tile(&mut h.tree, panel, 90.0, 0.0);
            layout_all(&mut h.tree);
            let report = h.paint_incremental_work();
            assert!(report.order_rebuilt, "插入节点必须记账绘制序维护");
            let expected = h.full_order();
            assert_eq!(h.order, expected, "插入 splice 后必须与全量前序一致");
            assert_eq!(h.scene().order(), expected.as_slice());

            h.tree
                .reorder_children(panel, &[third, extra, first, second])
                .expect("重排");
            let report = h.paint_incremental_work();
            assert!(report.order_rebuilt, "重排必须记账绘制序维护");
            let expected = h.full_order();
            assert_eq!(h.order, expected, "重排 splice 后必须与全量前序一致");

            h.tree.remove(extra).expect("删除");
            let report = h.paint_incremental_work();
            assert!(report.order_rebuilt, "删除节点必须记账绘制序维护");
            let expected = h.full_order();
            assert_eq!(h.order, expected, "删除 splice 后必须与全量前序一致");

            h.tree.append_child(after, second).expect("跨父移动");
            let report = h.paint_incremental_work();
            assert!(report.order_rebuilt, "跨父移动必须记账绘制序维护");
            let expected = h.full_order();
            assert_eq!(h.order, expected, "跨父移动后必须与全量前序一致");

            h.mark_paint(first);
            let stable = h.paint_incremental_work();
            assert!(!stable.order_rebuilt, "无结构变化的增量帧不得重建绘制序");
            assert_eq!(h.order, expected, "稳定帧不得改绘制序");
        }

        fn assert_render_slots(tree: &NodeTree, node: NodeId, order: &mut Vec<ChunkId>) -> u32 {
            let start = order.len() as u32;
            let own = tree.chunk_count(node) as u32;
            for index in 0..own as usize {
                order.push(tree.chunk_at(node, index).expect("chunk"));
            }
            let children: Vec<NodeId> = tree.children_ids(node).collect();
            let mut subtree = own;
            for child in children {
                subtree += assert_render_slots(tree, child, order);
            }
            let slot = &tree.render_slots[node.index() as usize];
            assert_eq!(u32::from(slot.own_chunks), own);
            assert_eq!(slot.subtree_chunks, subtree);
            assert_eq!(slot.order_pos, start);
            subtree
        }

        #[test]
        fn one_hundred_structural_edits_keep_order_and_render_slots_consistent() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let panel = NodeBuilder::boxed()
                .style(fixed_style(400.0, 300.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("panel");
            let side = NodeBuilder::boxed()
                .style(fixed_style(120.0, 300.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("side");
            let _sparse = NodeBuilder::boxed()
                .style(fixed_style(120.0, 100.0))
                .build(&mut h.tree, panel)
                .expect("sparse");
            let mut left: Vec<NodeId> = (0..4)
                .map(|index| tile(&mut h.tree, panel, index as f32 * 30.0, 0.0))
                .collect();
            let mut right: Vec<NodeId> = Vec::new();
            let mut hidden: Vec<NodeId> = Vec::new();
            layout_all(&mut h.tree);
            h.paint();
            let mut seed = 0x9E37_79B9_7F4A_7C15u64;
            for step in 0..100usize {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let choice = ((seed >> 33) % 8) as usize;
                match choice {
                    0 | 1 => left.push(tile(
                        &mut h.tree,
                        panel,
                        (step % 12) as f32 * 20.0,
                        ((step + 7) % 12) as f32 * 20.0,
                    )),
                    2 => right.push(tile(&mut h.tree, side, 0.0, step as f32 * 6.0)),
                    3 if !left.is_empty() => {
                        let index = (step * 7) % left.len();
                        let node = left.remove(index);
                        h.tree.remove(node).expect("删除面板 tile");
                    }
                    4 if !right.is_empty() => {
                        let node = right.remove((step * 3) % right.len());
                        h.tree.remove(node).expect("删除 side tile");
                    }
                    5 if left.len() >= 2 => {
                        let mut order: Vec<NodeId> = h.tree.children_ids(panel).collect();
                        let shift = 1 + step % (order.len() - 1);
                        order.rotate_left(shift);
                        h.tree.reorder_children(panel, &order).expect("重排");
                    }
                    6 if !left.is_empty() => {
                        let node = left[(step * 5) % left.len()];
                        h.tree.append_child(side, node).expect("跨父移动");
                        left.retain(|entry| *entry != node);
                        right.push(node);
                    }
                    7 if !left.is_empty() => {
                        let node = left[(step * 11) % left.len()];
                        if hidden.contains(&node) {
                            hidden.retain(|entry| *entry != node);
                            h.tree.set_style_patch_for_test(node, StylePatch::default());
                        } else {
                            hidden.push(node);
                            h.tree.set_style_patch_for_test(
                                node,
                                StylePatch {
                                    visible: Some(false),
                                    ..StylePatch::default()
                                },
                            );
                        }
                    }
                    _ => {}
                }
                layout_all(&mut h.tree);
                let report = h.paint_incremental_work();
                assert!(
                    report.order_rebuilt || choice == 7,
                    "结构编辑必须维护绘制序（step {step} choice {choice} left {} panel {} rebuilds {} splices {}）",
                    left.len(),
                    h.tree.child_count(panel),
                    h.tree.paint_counters().order_rebuilds,
                    h.tree.paint_counters().order_splice_roots,
                );
                let mut order = Vec::new();
                assert_render_slots(&h.tree, root, &mut order);
                assert_eq!(h.tree.chunks.order(), order.as_slice(), "step {step}");
                assert_eq!(h.full_order(), order, "step {step}");
                assert!(h.tree.order_matches_tree(), "step {step}");
            }
        }

        #[test]
        fn deleting_the_first_middle_and_last_child_splices_the_order() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let panel = NodeBuilder::boxed()
                .style(fixed_style(200.0, 100.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("panel");
            let first = tile(&mut h.tree, panel, 0.0, 0.0);
            let middle = tile(&mut h.tree, panel, 30.0, 0.0);
            let last = tile(&mut h.tree, panel, 60.0, 0.0);
            let after = tile(&mut h.tree, root, 0.0, 120.0);
            layout_all(&mut h.tree);
            h.paint();

            h.tree.remove(first).expect("删除首子");
            assert!(h.tree.order_matches_tree(), "删除首子后绘制序必须一致");
            assert_eq!(h.tree.chunks.order().to_vec(), h.full_order());

            h.tree.remove(last).expect("删除尾子");
            assert!(h.tree.order_matches_tree(), "删除尾子后绘制序必须一致");
            assert_eq!(h.tree.chunks.order().to_vec(), h.full_order());

            h.tree.remove(middle).expect("删除中间子");
            assert!(h.tree.order_matches_tree(), "删除中间子后绘制序必须一致");
            let report = h.paint_incremental_work();
            assert_eq!(
                h.order,
                h.full_order(),
                "删除后绘制序必须等于全量前序（保留 after）"
            );
            assert!(report.order_rebuilt);
            let _ = after;
        }

        #[test]
        fn moving_a_painted_subtree_across_parents_splices_its_chunks() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let left = NodeBuilder::boxed()
                .style(fixed_style(200.0, 100.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("left");
            let right = NodeBuilder::boxed()
                .style(fixed_style(200.0, 100.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("right");
            let inner = NodeBuilder::boxed()
                .style(fixed_style(60.0, 40.0))
                .paint(with_white())
                .build(&mut h.tree, left)
                .expect("inner");
            let grandchild = tile(&mut h.tree, inner, 0.0, 0.0);
            layout_all(&mut h.tree);
            h.paint();
            assert!(h.tree.order_matches_tree());

            h.tree.append_child(right, inner).expect("跨父移动");
            assert!(
                h.tree.order_matches_tree(),
                "跨父移动必须在 anchor 处拼接整棵子树"
            );
            let expected = h.full_order();
            assert_eq!(h.tree.chunks.order().to_vec(), expected);
            let position = h
                .tree
                .chunks
                .order()
                .iter()
                .position(|chunk| Some(*chunk) == h.tree.chunk_of(inner))
                .expect("inner chunk");
            assert_eq!(
                position,
                usize::try_from(h.tree.render_slots[inner.index() as usize].order_pos)
                    .expect("order_pos"),
                "移动后 order_pos 必须等于实际下标"
            );
            let _ = grandchild;

            h.tree.append_child(left, inner).expect("移回原父");
            assert!(h.tree.order_matches_tree(), "移回原父后绘制序必须一致");
            h.mark_paint(inner);
            h.paint_incremental_work();
            assert_eq!(h.order, h.full_order(), "增量帧后绘制序必须与全量前序一致");
        }

        #[test]
        fn hiding_and_showing_a_painted_subtree_keeps_its_chunks_in_the_order() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let panel = NodeBuilder::boxed()
                .style(fixed_style(200.0, 100.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("panel");
            let child = tile(&mut h.tree, panel, 0.0, 0.0);
            let sibling = tile(&mut h.tree, root, 0.0, 120.0);
            layout_all(&mut h.tree);
            h.paint();
            let before = h.tree.chunks.order().to_vec();
            let child_chunk = h.tree.chunk_of(child).expect("child chunk");

            h.tree.set_style_patch_for_test(
                child,
                StylePatch {
                    visible: Some(false),
                    ..StylePatch::default()
                },
            );
            h.mark_paint(child);
            h.paint_incremental_work();
            assert_eq!(
                h.tree.chunks.order().to_vec(),
                before,
                "隐藏 commit 必须把 chunk 留在绘制序里（subtree_chunks 不变）"
            );
            assert!(
                h.scene()
                    .chunk_primitives(child_chunk)
                    .is_some_and(<[Primitive]>::is_empty),
                "隐藏只清空 payload，不释放 chunk"
            );
            assert!(h.tree.order_matches_tree());

            h.tree
                .set_style_patch_for_test(child, StylePatch::default());
            h.paint_incremental_work();
            assert_eq!(
                h.tree.chunks.order().to_vec(),
                before,
                "重新显示不得改动绘制序成员"
            );
            assert!(
                h.scene()
                    .chunk_primitives(child_chunk)
                    .is_some_and(|primitives| !primitives.is_empty()),
                "重新显示必须复用原 chunk 重新发射"
            );
            assert!(h.tree.order_matches_tree());
            let _ = sibling;
        }

        #[test]
        fn a_no_draw_wrapper_places_children_at_its_subtree_start() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let wrapper = NodeBuilder::boxed()
                .style(fixed_style(200.0, 100.0))
                .build(&mut h.tree, root)
                .expect("no-draw wrapper");
            let after = tile(&mut h.tree, root, 0.0, 120.0);
            layout_all(&mut h.tree);
            h.paint();
            assert!(h.tree.chunk_of(wrapper).is_none(), "wrapper 自身无 chunk");

            let first = tile(&mut h.tree, wrapper, 0.0, 0.0);
            layout_all(&mut h.tree);
            h.paint_incremental_work();
            assert!(h.tree.order_matches_tree());
            let wrapper_start = h.tree.render_slots[wrapper.index() as usize].order_pos;
            assert_eq!(
                Some(wrapper_start as usize),
                h.tree
                    .chunks
                    .order()
                    .iter()
                    .position(|chunk| Some(*chunk) == h.tree.chunk_of(first)),
                "NoDraw 父的首子必须落在其子树起点"
            );

            let before_first = tile(&mut h.tree, wrapper, 30.0, 0.0);
            h.tree
                .reorder_children(wrapper, &[before_first, first])
                .expect("重排");
            layout_all(&mut h.tree);
            h.paint_incremental_work();
            assert!(h.tree.order_matches_tree());
            assert_eq!(
                h.tree.render_slots[wrapper.index() as usize].order_pos,
                wrapper_start,
                "NoDraw 父的子树起点不得因首子换成新 chunk 而漂移"
            );
            let _ = after;
        }

        #[test]
        fn a_newly_visible_node_is_spliced_at_its_preorder_anchor() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let first = tile(&mut h.tree, root, 0.0, 0.0);
            let hidden = NodeBuilder::boxed()
                .layout_override(LogicalRect::new(px(0.0), px(40.0), px(24.0), px(18.0)))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("hidden");
            let last = tile(&mut h.tree, root, 0.0, 80.0);
            layout_all(&mut h.tree);
            h.tree.set_style_patch_for_test(
                hidden,
                StylePatch {
                    visible: Some(false),
                    ..StylePatch::default()
                },
            );
            h.paint();
            assert!(h.tree.chunk_of(hidden).is_none(), "隐藏节点首帧无 chunk");
            assert_eq!(h.order, h.full_order());

            h.tree.set_style_patch_for_test(
                hidden,
                StylePatch {
                    visible: Some(true),
                    ..StylePatch::default()
                },
            );
            h.mark_paint(hidden);
            let report = h.paint_incremental_work();
            assert!(report.order_rebuilt, "重新显示必须 splice 进绘制序");
            let expected = h.full_order();
            let chunk = h.tree.chunk_of(hidden).expect("重新显示必须新建 chunk");
            assert_eq!(h.order, expected, "插入锚点必须落在全量前序位置");
            let position = h
                .order
                .iter()
                .position(|entry| *entry == chunk)
                .expect("chunk");
            let first_chunk = h.tree.chunk_of(first).expect("first");
            let last_chunk = h.tree.chunk_of(last).expect("last");
            assert!(
                position
                    > h.order
                        .iter()
                        .position(|entry| *entry == first_chunk)
                        .expect("first"),
                "必须排在 previous sibling 之后"
            );
            assert!(
                position
                    < h.order
                        .iter()
                        .position(|entry| *entry == last_chunk)
                        .expect("last"),
                "必须排在 next sibling 之前"
            );
        }

        fn hidden_tiles(h: &mut Harness, panel: NodeId, count: usize) -> Vec<NodeId> {
            let mut hidden = Vec::with_capacity(count);
            for index in 0..count {
                let node = tile(
                    &mut h.tree,
                    panel,
                    (index % 40) as f32 * 10.0,
                    (index / 40) as f32 * 10.0,
                );
                h.tree.set_style_patch_for_test(
                    node,
                    StylePatch {
                        visible: Some(false),
                        ..StylePatch::default()
                    },
                );
                hidden.push(node);
            }
            hidden
        }

        fn reveal(h: &mut Harness, hidden: &[NodeId]) {
            for node in hidden {
                h.tree
                    .set_style_patch_for_test(*node, StylePatch::default());
            }
        }

        #[test]
        fn a_handful_of_newly_visible_chunks_are_spliced_by_anchor() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let panel = NodeBuilder::boxed()
                .style(fixed_style(640.0, 480.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("panel");
            let hidden = hidden_tiles(&mut h, panel, 4);
            layout_all(&mut h.tree);
            h.paint();
            assert_eq!(h.order, h.full_order(), "前置：隐藏节点不进入绘制序");
            let rebuilds = h.tree.paint_counters().order_rebuilds;

            reveal(&mut h, &hidden);
            let report = h.paint_incremental_work();
            assert!(report.order_rebuilt, "新可见 chunk 必须维护绘制序");
            let expected = h.full_order();
            assert_eq!(h.order, expected, "splice 后绘制序必须与全量前序一致");
            assert_eq!(h.scene().order(), expected.as_slice());
            assert_eq!(
                h.tree.paint_counters().order_splice_roots,
                4,
                "4 条新可见 chunk 必须逐条锚点 splice"
            );
            assert_eq!(
                h.tree.paint_counters().order_rebuilds,
                rebuilds,
                "少量结构变化不得回退全量重建"
            );
            assert!(h.tree.order_matches_tree());
        }

        #[test]
        fn a_thousand_newly_visible_chunks_fall_back_to_one_order_rebuild() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let panel = NodeBuilder::boxed()
                .style(fixed_style(640.0, 480.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("panel");
            let hidden = hidden_tiles(&mut h, panel, 1_000);
            layout_all(&mut h.tree);
            h.paint();
            assert_eq!(h.order, h.full_order(), "前置：隐藏节点不进入绘制序");
            let rebuilds = h.tree.paint_counters().order_rebuilds;

            reveal(&mut h, &hidden);
            let report = h.paint_incremental_work();
            assert!(report.order_rebuilt, "1000 条新可见 chunk 必须维护绘制序");
            let expected = h.full_order();
            assert_eq!(h.order, expected, "整序重建后必须与全量前序一致");
            assert_eq!(h.scene().order(), expected.as_slice());
            assert_eq!(
                h.tree.paint_counters().order_rebuilds,
                rebuilds + 1,
                "超过 splice 阈值必须回退一次整序重建"
            );
            assert!(h.tree.order_matches_tree());
        }
    }

    mod effect {
        use super::*;
        use crate::render::chain::{Channel, EffectAlpha};

        fn alpha_of(harness: &Harness, node: NodeId) -> EffectAlpha {
            let chain = harness.tree.render_slots[node.index() as usize].chain;
            harness
                .tree
                .chains()
                .effect_alpha(harness.tree.chains().chain_effect(chain))
        }

        fn channel_of(harness: &Harness, node: NodeId) -> Option<Channel> {
            let chain = harness.tree.render_slots[node.index() as usize].chain;
            harness
                .tree
                .chains()
                .effect_channel(harness.tree.chains().chain_effect(chain))
        }

        fn set_bounds(harness: &mut Harness, node: NodeId, rect: LogicalRect) {
            let _ = harness.tree.set_layout_for_test(
                node,
                crate::node::tree::LayoutBox {
                    bounds: rect,
                    border: crate::math::LogicalEdges::ZERO,
                },
            );
        }

        fn solid_fill(primitives: &[Primitive]) -> Color {
            primitives
                .iter()
                .find_map(|primitive| match primitive {
                    Primitive::Quad(quad) => match quad.paint {
                        QuadPaint::Solid { fill, .. } => Some(fill),
                        QuadPaint::Gradient(_) => None,
                    },
                    _ => None,
                })
                .expect("solid quad")
        }

        fn fade_group(harness: &mut Harness, opacity: f32) -> NodeId {
            let root = harness.tree.root();
            let group = NodeBuilder::boxed()
                .style(fixed_style(120.0, 80.0))
                .paint(with_white())
                .build(&mut harness.tree, root)
                .expect("group");
            let _ = harness.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(opacity),
                    ..StylePatch::default()
                },
            );
            layout_all(&mut harness.tree);
            group
        }

        fn pad_group(harness: &mut Harness, opacity: f32) -> NodeId {
            let root = harness.tree.root();
            let group = NodeBuilder::boxed()
                .style(fixed_style(120.0, 80.0))
                .build(&mut harness.tree, root)
                .expect("wrapper");
            let _ = harness.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(opacity),
                    ..StylePatch::default()
                },
            );
            layout_all(&mut harness.tree);
            group
        }

        #[test]
        fn a_group_root_interns_one_chain_that_survives_alpha_changes() {
            let mut h = Harness::new();
            let group = fade_group(&mut h, 0.5);
            h.paint();
            let first = h.tree.render_slots[group.index() as usize].chain;
            assert_ne!(first, ChainId::NONE, "组根必须写 RenderSlot.chain");
            assert_eq!(
                channel_of(&h, group),
                Some(Channel::Linear),
                "单 op 组是 Linear"
            );
            assert_eq!(alpha_of(&h, group).content(), 0.5);
            let chunk = h.tree.chunk_of(group).expect("chunk");
            assert_eq!(
                h.tree.chunks.get(chunk).expect("chunk").chain,
                first,
                "chunk 必须带同一条 chain"
            );
            assert_eq!(
                solid_fill(&chunk_primitives(&h, group)),
                group_faded(&h, group, Color::WHITE, 0.5)
            );
            assert_eq!(group_alpha_total(&h, group, 0.5), 0.5);

            let _ = h.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(0.25),
                    ..StylePatch::default()
                },
            );
            let report = h.paint_incremental_work();
            assert!(!report.order_rebuilt, "组 α 变化不改绘制序");
            assert_eq!(
                h.tree.render_slots[group.index() as usize].chain,
                first,
                "α 数值变化必须复用同一个 chain / effect id"
            );
            assert_eq!(alpha_of(&h, group).content(), 0.25);
            assert_eq!(
                solid_fill(&chunk_primitives(&h, group)),
                group_faded(&h, group, Color::WHITE, 0.25)
            );
            assert_eq!(group_alpha_total(&h, group, 0.25), 0.25);
        }

        #[test]
        fn a16_linear_inside_linear_multiplies_both_locals_once() {
            let mut h = Harness::new();
            let wrapper = pad_group(&mut h, 0.5);
            let inner = NodeBuilder::boxed()
                .style(fixed_style(100.0, 60.0))
                .paint(with_white())
                .build(&mut h.tree, wrapper)
                .expect("inner");
            let _ = h.tree.set_style_patch_for_test(
                inner,
                StylePatch {
                    opacity: Some(0.5),
                    ..StylePatch::default()
                },
            );
            layout_all(&mut h.tree);
            h.paint();

            assert_eq!(
                channel_of(&h, wrapper),
                Some(Channel::Linear),
                "wrapper 只有 1 个 op"
            );
            assert_eq!(channel_of(&h, inner), Some(Channel::Linear));
            let wrapper_alpha = alpha_of(&h, wrapper);
            let inner_alpha = alpha_of(&h, inner);
            assert_eq!(wrapper_alpha.local, 0.5);
            assert_eq!(wrapper_alpha.linear_up, 1.0);
            assert_eq!(inner_alpha.local, 0.5);
            assert_eq!(inner_alpha.linear_up, 0.5);
            assert_eq!(inner_alpha.content(), 0.25, "A16: 0.5 × 0.5 = 0.25");
            assert_eq!(
                solid_fill(&chunk_primitives(&h, inner)),
                group_faded(&h, inner, Color::WHITE, 0.25),
                "组 α 只施加一次（发射期烘焙或 palette 通道）"
            );
            assert_eq!(group_alpha_total(&h, inner, 0.25), 0.25, "A16: 0.25");
        }

        #[test]
        fn a11_linear_wrapper_over_a_layer_keeps_the_content_alpha_flat() {
            let mut h = Harness::new();
            let wrapper = pad_group(&mut h, 0.5);
            let layer = NodeBuilder::boxed()
                .style(fixed_style(100.0, 80.0))
                .paint(with_white())
                .build(&mut h.tree, wrapper)
                .expect("layer");
            let _ = h.tree.set_style_patch_for_test(
                layer,
                StylePatch {
                    opacity: Some(0.5),
                    ..StylePatch::default()
                },
            );
            let first = NodeBuilder::boxed()
                .paint(with_white())
                .build(&mut h.tree, layer)
                .expect("first");
            let second = NodeBuilder::boxed()
                .paint(with_white())
                .build(&mut h.tree, layer)
                .expect("second");
            layout_all(&mut h.tree);
            set_bounds(
                &mut h,
                first,
                LogicalRect::new(px(4.0), px(4.0), px(40.0), px(30.0)),
            );
            set_bounds(
                &mut h,
                second,
                LogicalRect::new(px(20.0), px(16.0), px(40.0), px(30.0)),
            );
            set_bounds(
                &mut h,
                layer,
                LogicalRect::new(px(0.0), px(0.0), px(100.0), px(80.0)),
            );
            h.paint();

            assert_eq!(
                channel_of(&h, wrapper),
                Some(Channel::Linear),
                "wrapper 只有 1 个 layer op"
            );
            assert_eq!(
                channel_of(&h, layer),
                Some(Channel::Layer),
                "重叠内容 ⇒ Layer"
            );
            let layer_alpha = alpha_of(&h, layer);
            assert_eq!(layer_alpha.local, 0.5);
            assert_eq!(layer_alpha.linear_up, 0.5);
            assert_eq!(layer_alpha.content(), 1.0, "A11: 层内容 α_content ≡ 1");
            assert_eq!(layer_alpha.composite(), 0.25, "A11: 合成 α = 0.5 × 0.5");
            assert_eq!(
                solid_fill(&chunk_primitives(&h, layer)),
                group_faded(&h, layer, Color::WHITE, 0.25),
                "Layer 组内容按层 α 合成或被 palette 通道施加一次"
            );
            assert_eq!(
                group_alpha_total(&h, layer, 0.25),
                0.25,
                "A11: 0.5 × 0.5 = 0.25"
            );
        }

        #[test]
        fn a_canvas_group_is_forced_to_layer_and_keeps_the_flat_content_alpha() {
            let mut h = Harness::new();
            let group = fade_group(&mut h, 0.5);
            let canvas = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(20.0)));
            let node = NodeBuilder::canvas(canvas)
                .style(fixed_style(40.0, 20.0))
                .build(&mut h.tree, group)
                .expect("canvas");
            layout_all(&mut h.tree);
            h.paint();

            let chain = h.tree.render_slots[group.index() as usize].chain;
            let effect = h
                .tree
                .chains()
                .effect_node(h.tree.chains().chain_effect(chain))
                .expect("effect");
            assert_eq!(effect.channel, Channel::Layer, "含 Canvas 的组强制 Layer");
            assert!(effect.has_canvas());
            assert!(effect.layer_pass());
            assert_eq!(
                alpha_of(&h, group).content(),
                1.0,
                "Layer 组内容 α_content ≡ 1"
            );
            assert_eq!(
                solid_fill(&chunk_primitives(&h, group)),
                group_faded(&h, group, Color::WHITE, 0.5),
                "组内 quad 的 α 只经唯一通道施加一次"
            );
            assert_eq!(group_alpha_total(&h, group, 0.5), 0.5);
            let _ = node;
        }

        #[test]
        fn a_two_op_group_without_overlap_is_linear_and_with_overlap_is_layer() {
            for overlap in [false, true] {
                let mut h = Harness::new();
                let group = pad_group(&mut h, 0.5);
                let first = NodeBuilder::boxed()
                    .paint(with_white())
                    .build(&mut h.tree, group)
                    .expect("first");
                let second = NodeBuilder::boxed()
                    .paint(with_white())
                    .build(&mut h.tree, group)
                    .expect("second");
                layout_all(&mut h.tree);
                set_bounds(
                    &mut h,
                    first,
                    LogicalRect::new(px(0.0), px(0.0), px(20.0), px(20.0)),
                );
                let second_x = if overlap { 10.0 } else { 400.0 };
                set_bounds(
                    &mut h,
                    second,
                    LogicalRect::new(px(second_x), px(0.0), px(20.0), px(20.0)),
                );
                h.paint();
                let expected = if overlap {
                    Channel::Layer
                } else {
                    Channel::Linear
                };
                assert_eq!(
                    channel_of(&h, group),
                    Some(expected),
                    "overlap={overlap}: 2 op 的组必须按相交判定通道"
                );
            }
        }

        #[test]
        fn a_self_overlapping_primitive_kind_keeps_the_group_opaque() {
            assert!(
                super::super::classify_op(&Primitive::GlyphRun(GlyphRun {
                    color: Color::WHITE,
                    glyphs: Vec::new(),
                }))
                .self_overlap
            );
            let surface = Canvas::new(LogicalRect::new(px(0.0), px(0.0), px(10.0), px(10.0)));
            assert!(
                super::super::classify_op(&Primitive::Canvas(CanvasDraw {
                    canvas: Arc::new(surface),
                    offset: LogicalPoint::ZERO,
                }))
                .canvas
            );
        }

        #[test]
        fn restoring_the_group_alpha_to_one_releases_the_effect() {
            let mut h = Harness::new();
            let group = fade_group(&mut h, 0.5);
            h.paint();
            assert_eq!(h.tree.chains().effect_count(), 1, "只有一个组根");
            let _ = h
                .tree
                .set_style_patch_for_test(group, StylePatch::default());
            let _ = h.paint_incremental_work();
            assert_eq!(
                h.tree.render_slots[group.index() as usize].chain,
                ChainId::NONE,
                "回到 α=1 ⇒ 组根消失，chain 回到 NONE"
            );
            assert_eq!(h.tree.chains().effect_count(), 0, "effect 槽必须释放");
            assert_eq!(
                solid_fill(&chunk_primitives(&h, group)),
                Color::WHITE,
                "恢复后不再乘 α"
            );
        }

        #[test]
        fn the_palette_is_published_as_a_full_snapshot_once_per_change() {
            let mut h = Harness::new();
            let group = fade_group(&mut h, 0.5);
            h.paint();
            let update = h.tree.chains_mut().take_palette().expect("palette");
            assert_eq!(update.values.effects().len(), 1);
            assert!(
                h.tree.chains_mut().take_palette().is_none(),
                "同一帧只发一次"
            );

            let settled = h.paint();
            assert_eq!(settled.rebuilt, 0, "稳定帧零重建");
            assert!(
                h.tree.chains_mut().take_palette().is_none(),
                "无变化 ⇒ 不发 palette"
            );
            let _ = group;
        }

        #[test]
        fn an_intermediate_group_alpha_change_only_touches_the_palette() {
            let mut h = Harness::new();
            let group = fade_group(&mut h, 0.5);
            h.paint();
            let chain = h.tree.render_slots[group.index() as usize].chain;
            let effect = h.tree.chains().chain_effect(chain);
            let chunk = h.tree.chunk_of(group).expect("chunk");
            let version = chunk_version(&h, chunk);
            let bounds = h
                .tree
                .chains()
                .effect_node(effect)
                .expect("effect")
                .content_bounds_local;
            assert!(!bounds.is_empty());

            assert!(h.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(0.25),
                    ..StylePatch::default()
                }
            ));
            assert!(h.tree.has_effect_work(), "α 数值变 ⇒ EFFECT_FX 工作");
            assert!(!h.tree.has_paint_work(), "α 数值变不得标 PAINT");

            let report = h.paint_incremental_work();
            assert_eq!(report.rebuilt, 0, "EFFECT_FX 帧零重发射");
            assert!(
                report.damage.rects > 0,
                "EFFECT_FX 帧必须产生组 bounds 的 damage"
            );
            assert_eq!(chunk_version(&h, chunk), version, "chunk 版本不变");
            assert_eq!(
                h.tree.chains().chain_effect(chain),
                effect,
                "effect id 与 chain 都稳定"
            );
            assert_eq!(
                h.tree.chains().effect_alpha(effect).local,
                0.25,
                "EffectNode.alpha_local 原地更新"
            );
            assert_eq!(palette_alpha_of(&h, group), 0.25, "palette 条目重建");
            assert!(!h.tree.has_effect_work(), "工作项排空");
        }

        #[test]
        fn a_large_group_fast_alpha_frame_re_encodes_no_instance() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let group = NodeBuilder::boxed()
                .style(fixed_style(200.0, 200.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("group");
            let mut children = Vec::new();
            for index in 0..64 {
                let child = NodeBuilder::boxed()
                    .style(fixed_style(10.0, 10.0))
                    .paint(with_white())
                    .build(&mut h.tree, group)
                    .expect("child");
                let _ = h.tree.set_layout_for_test(
                    child,
                    crate::node::tree::LayoutBox {
                        bounds: LogicalRect::new(
                            px((index % 8) as f32 * 10.0),
                            px((index / 8) as f32 * 10.0),
                            px(10.0),
                            px(10.0),
                        ),
                        border: crate::math::LogicalEdges::ZERO,
                    },
                );
                children.push(child);
            }
            let _ = h.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(0.5),
                    ..StylePatch::default()
                },
            );
            layout_all(&mut h.tree);
            h.paint();
            let chain = h.tree.render_slots[group.index() as usize].chain;
            let effect = h.tree.chains().chain_effect(chain);
            assert!(
                h.tree
                    .chains()
                    .effect_node(effect)
                    .expect("effect")
                    .palette_subtree(),
                "纯 Quad 组必须整棵子树走 palette"
            );

            assert!(h.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(0.25),
                    ..StylePatch::default()
                }
            ));
            assert!(!h.tree.has_paint_work(), "后代不得被标 PAINT");
            let report = h.paint_incremental_work();
            assert_eq!(report.rebuilt, 0, "快通道帧零重发射");
            for child in &children {
                assert!(
                    !chunk_primitives(&h, *child).is_empty(),
                    "子 chunk 保留（不重发射）"
                );
            }
            assert_eq!(palette_alpha_of(&h, group), 0.25);
            assert_eq!(
                palette_alpha_of(&h, children[0]),
                0.25,
                "后代同一条 palette 值"
            );
        }

        #[test]
        fn alpha_crossing_one_stays_a_structure_change() {
            let mut h = Harness::new();
            let group = fade_group(&mut h, 0.5);
            h.paint();
            assert!(
                h.tree
                    .set_style_patch_for_test(group, StylePatch::default())
            );
            assert!(!h.tree.has_effect_work(), "α 回到 1.0 不走 EFFECT_FX");
            assert!(h.tree.has_paint_work(), "α 跨 1.0 ⇒ PAINT 子树");
            let report = h.paint_incremental_work();
            assert!(report.rebuilt >= 1, "组拆解必须重发射");
            assert_eq!(
                h.tree.render_slots[group.index() as usize].chain,
                ChainId::NONE,
                "组消失后 chain 归零"
            );
        }

        fn layered_group(harness: &mut Harness, opacity: f32) -> NodeId {
            let group = pad_group(harness, opacity);
            let colors = [Color::WHITE, Color::BLACK];
            let mut children = Vec::with_capacity(colors.len());
            for fill in colors {
                let child = NodeBuilder::boxed()
                    .paint(PaintSpec {
                        background: fill,
                        ..PaintSpec::default()
                    })
                    .build(&mut harness.tree, group)
                    .expect("child");
                children.push(child);
            }
            layout_all(&mut harness.tree);
            for (index, child) in children.into_iter().enumerate() {
                set_bounds(
                    harness,
                    child,
                    LogicalRect::new(px(index as f32 * 10.0), px(0.0), px(20.0), px(20.0)),
                );
            }
            group
        }

        #[test]
        fn a_group_alpha_reaching_zero_never_takes_the_merged_group_path() {
            let mut h = Harness::new();
            let group = layered_group(&mut h, 0.5);
            h.paint();
            assert_eq!(channel_of(&h, group), Some(Channel::Layer));
            assert_eq!(h.tree.layers().ops().len(), 1, "重叠组必须产出一层");
            assert!(
                !h.tree.layers().ops()[0].target.is_none(),
                "α=0.5 的层必须有 target"
            );

            assert!(h.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(0.0),
                    ..StylePatch::default()
                }
            ));
            assert!(
                !h.tree.has_effect_work(),
                "α 跨 0 不得走 EFFECT_FX（composite=0 时层必须退出合成）"
            );
            assert!(h.tree.has_paint_work(), "α 跨 0 ⇒ PAINT/结构");
            let crossed = h.paint_incremental_work();
            assert!(crossed.rebuilt >= 1, "跨 0 必须重发射组内容");
            assert!(
                h.tree
                    .layers()
                    .ops()
                    .iter()
                    .all(|layer| layer.composite == 0.0),
                "α=0 的层不得以复活后的 α 留在层表"
            );

            assert!(h.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(0.5),
                    ..StylePatch::default()
                }
            ));
            assert!(!h.tree.has_effect_work(), "从 0 回来同样必须走 PAINT");
            let _ = h.paint_incremental_work();
            h.paint();
            let layers = h.tree.layers().ops();
            assert_eq!(layers.len(), 1, "下一全量帧必须重建该层");
            assert!(!layers[0].target.is_none(), "下一全量帧 target 必须恢复");
            assert_eq!(layers[0].composite, 0.5);
        }

        #[test]
        fn a_group_alpha_returning_to_one_drops_its_layer_in_the_same_frame() {
            let mut h = Harness::new();
            let group = layered_group(&mut h, 0.5);
            h.paint();
            assert_eq!(h.tree.layers().ops().len(), 1);

            assert!(
                h.tree
                    .set_style_patch_for_test(group, StylePatch::default())
            );
            assert!(!h.tree.has_effect_work(), "α 回 1.0 不走 EFFECT_FX");
            assert!(h.tree.has_paint_work(), "α 回 1.0 ⇒ PAINT");
            let _ = h.paint_incremental_work();
            assert_eq!(channel_of(&h, group), None, "effect 已释放");
            assert!(
                h.tree.layers().ops().is_empty(),
                "effect 消失必须当帧删层（不得残留 8 帧后按 α=1.0 重画）"
            );
            for _ in 0..8 {
                let _ = h.paint_incremental_work();
                assert!(
                    h.tree.layers().ops().is_empty(),
                    "之后的增量帧不得复活孤儿层"
                );
            }
        }

        #[test]
        fn a_group_with_screen_baked_content_becomes_a_layer_group() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let group = NodeBuilder::boxed()
                .style(fixed_style(100.0, 100.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("group");
            let geometry_id = h.geometry.insert(long_geometry(3)).expect("几何");
            let geometry = NodeBuilder::geometry(geometry_id)
                .style(fixed_style(30.0, 30.0))
                .build(&mut h.tree, group)
                .expect("geometry");
            layout_all(&mut h.tree);
            let _ = h.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(0.5),
                    ..StylePatch::default()
                },
            );
            for node in [group, geometry] {
                let _ = h.tree.set_layout_for_test(
                    node,
                    crate::node::tree::LayoutBox {
                        bounds: LogicalRect::new(px(0.0), px(0.0), px(40.0), px(40.0)),
                        border: crate::math::LogicalEdges::ZERO,
                    },
                );
            }
            let _ = h.paint();
            assert_eq!(
                channel_of(&h, group),
                Some(Channel::Layer),
                "组内含 screen-baked chunk（几何/画布）必须强制 Layer 通道"
            );
            let chain = h.tree.render_slots[group.index() as usize].chain;
            let effect = h.tree.chains().chain_effect(chain);
            let layers = h.tree.layers().ops();
            assert_eq!(layers.len(), 1, "含几何内容的组必须成为离屏层");
            assert_eq!(layers[0].composite, 0.5);
            let chunk = h.tree.chunk_at(geometry, 0).expect("块 chunk");
            assert_eq!(
                h.scene().chunk_effect(chunk),
                effect.index(),
                "screen-baked chunk 的 effect 必须指向所在层"
            );
            let version = h.scene().chunk_payload(chunk);
            let _ = h.tree.set_style_patch_for_test(
                group,
                StylePatch {
                    opacity: Some(0.25),
                    ..StylePatch::default()
                },
            );
            let _ = h.paint_incremental_work();
            assert_eq!(
                h.scene().chunk_payload(chunk),
                version,
                "组 α 变化不得重发射 screen-baked chunk"
            );
            assert_eq!(
                palette_alpha_of(&h, geometry),
                0.25,
                "α 只经 palette/合成施加"
            );
        }

        #[test]
        fn a_popup_opacity_multiplies_into_the_group_alpha() {
            let mut h = Harness::new();
            let root = h.tree.root();
            let node = NodeBuilder::boxed()
                .style(fixed_style(60.0, 40.0))
                .paint(with_white())
                .build(&mut h.tree, root)
                .expect("popup root");
            let _ = h.tree.set_style_patch_for_test(
                node,
                StylePatch {
                    opacity: Some(0.5),
                    ..StylePatch::default()
                },
            );
            h.tree.set_popup_transform(
                node,
                Some(crate::node::tree::PopupTransform {
                    offset: LogicalPoint::ZERO,
                    opacity: 0.5,
                    scale: 1.0,
                    pivot: LogicalPoint::ZERO,
                    blocked: false,
                }),
            );
            layout_all(&mut h.tree);
            h.paint();

            assert_eq!(channel_of(&h, node), Some(Channel::Linear));
            assert_eq!(alpha_of(&h, node).local, 0.25, "A15: 双 α 源相乘");
            assert_eq!(
                solid_fill(&chunk_primitives(&h, node)),
                group_faded(&h, node, Color::WHITE, 0.25)
            );
            assert_eq!(
                group_alpha_total(&h, node, 0.25),
                0.25,
                "A15: 0.25 只施加一次"
            );
        }
    }
    fn overlapping_paint() -> PaintSpec {
        PaintSpec {
            gradient: Some(Gradient {
                from: Color::WHITE,
                to: Color::BLACK,
                kind: GradientKind::Horizontal,
            }),
            border: Some(Border {
                width: px(1.0),
                color: Color::BLACK,
            }),
            ..PaintSpec::default()
        }
    }

    fn fade(h: &mut Harness, node: NodeId, alpha: f32) {
        let _ = h.tree.set_style_patch_for_test(
            node,
            StylePatch {
                opacity: Some(alpha),
                ..StylePatch::default()
            },
        );
    }

    #[test]
    fn a_single_op_group_is_linear_and_produces_no_layer_op() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(40.0, 30.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("node");
        layout_all(&mut h.tree);
        fade(&mut h, node, 0.5);
        let _ = h.paint();
        assert!(
            h.tree.layers().ops().is_empty(),
            "单 op 组走 Linear 通道，不得产生 LayerOp"
        );
    }

    #[test]
    fn an_overlapping_group_becomes_one_layer_op_with_its_content_chunk() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(40.0, 30.0))
            .paint(overlapping_paint())
            .build(&mut h.tree, root)
            .expect("node");
        layout_all(&mut h.tree);
        fade(&mut h, node, 0.5);
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 1, "重叠组必须成为离屏层");
        let layer = &layers[0];
        let chunk = h.tree.chunk_of(node).expect("chunk");
        assert_eq!(layer.content.len(), 1, "层内容 = 该组自己的 chunk");
        assert_eq!(layer.content[0].chunk, chunk);
        assert_eq!(layer.composite, 0.5);
        assert_eq!(layer.depth, 0);
        assert_eq!(layer.nested, 0);
        assert!(!layer.target.is_none(), "Layer 组必须带 target 桶");
        assert!(
            layer.target.logical_rect().union(layer.absolute_bounds())
                == layer.target.logical_rect(),
            "桶必须包含层组的绝对内容包围盒"
        );
        assert_eq!(
            layer.target.origin(),
            [
                (layer.absolute_bounds().origin.x.value() / 64.0).floor() * 64.0,
                (layer.absolute_bounds().origin.y.value() / 64.0).floor() * 64.0
            ],
            "target 原点是层组绝对包围盒的 64 px 桶（不是组局部坐标）"
        );
        assert!(
            layer.content[0].translate[0].is_finite() && layer.content[0].translate[1].is_finite()
        );
    }

    #[test]
    fn a_popup_layer_upgrade_matches_a_full_paint() {
        fn build() -> (Harness, NodeId) {
            let mut h = Harness::new();
            let root = h.tree.root();
            let content = NodeBuilder::boxed()
                .style(fixed_style(120.0, 80.0))
                .build(&mut h.tree, root)
                .expect("content");
            for index in 0..4 {
                let _ = NodeBuilder::boxed()
                    .layout_override(LogicalRect::new(
                        px((index % 2) as f32 * 40.0),
                        px((index / 2) as f32 * 40.0),
                        px(40.0),
                        px(40.0),
                    ))
                    .paint(with_white())
                    .build(&mut h.tree, content)
                    .expect("child");
            }
            layout_all(&mut h.tree);
            let _ = h.paint();
            (h, content)
        }
        fn transform(h: &Harness, content: NodeId) -> Option<crate::node::tree::PopupTransform> {
            let bounds = h.tree.get(content).expect("content").layout().bounds;
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::ZERO,
                opacity: 0.9,
                scale: 0.9,
                pivot: LogicalPoint::new(
                    bounds.origin.x + bounds.size.width / 2.0,
                    bounds.origin.y + bounds.size.height / 2.0,
                ),
                blocked: false,
            })
        }
        let (mut upgrade, upgrade_content) = build();
        let (mut authority, authority_content) = build();
        upgrade
            .tree
            .set_popup_transform(upgrade_content, transform(&upgrade, upgrade_content));
        let report = upgrade.paint_incremental_work();
        assert!(!report.damage.full, "升级帧不得整帧 damage");
        authority
            .tree
            .set_popup_transform(authority_content, transform(&authority, authority_content));
        let _ = authority.paint();

        assert_eq!(
            upgrade.tree.chunks.order(),
            authority.tree.chunks.order(),
            "升级帧绘制序必须与权威全量帧一致"
        );
        for node in upgrade.tree.dfs_ids() {
            let chunk = upgrade.tree.chunk_of(node);
            assert_eq!(chunk, authority.tree.chunk_of(node), "chunk 分配必须一致");
            if let Some(chunk) = chunk {
                assert_eq!(
                    upgrade.scene().chunk_primitives(chunk),
                    authority.scene().chunk_primitives(chunk),
                    "chunk 图元必须与权威全量帧一致"
                );
            }
        }
        let target = {
            let upgraded = upgrade.tree.layers().ops();
            let expected = authority.tree.layers().ops();
            assert_eq!(upgraded.len(), 1, "升级帧必须建立一条合成层");
            assert_eq!(expected.len(), 1);
            assert_eq!(upgraded[0].target, expected[0].target, "target 桶必须一致");
            assert_eq!(
                upgraded[0].composite.to_bits(),
                expected[0].composite.to_bits(),
                "合成 α 必须一致"
            );
            assert_eq!(upgraded[0].bounds, expected[0].bounds);
            assert_eq!(upgraded[0].pivot, expected[0].pivot);
            assert_eq!(upgraded[0].depth, expected[0].depth);
            assert_eq!(upgraded[0].content.len(), expected[0].content.len());
            for (actual, expected) in upgraded[0].content.iter().zip(&expected[0].content) {
                assert_eq!(actual.chunk, expected.chunk);
                assert_eq!(actual.translate, expected.translate);
                assert_eq!(actual.clips.len(), expected.clips.len());
            }
            upgraded[0].target
        };
        let upgraded_slot = upgrade.tree.layer_scale(upgrade_content).expect("合成槽位");
        let expected_slot = authority
            .tree
            .layer_scale(authority_content)
            .expect("权威合成槽位");
        assert_eq!(upgraded_slot.pivot, expected_slot.pivot);
        assert_eq!(upgraded_slot.bounds, expected_slot.bounds);

        upgrade.tree.set_popup_transform(
            upgrade_content,
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::ZERO,
                opacity: 0.5,
                scale: 0.8,
                pivot: transform(&upgrade, upgrade_content)
                    .expect("transform")
                    .pivot,
                blocked: false,
            }),
        );
        let palette_only = upgrade.paint_incremental_work();
        assert!(palette_only.rebuilt <= 1, "后续帧只允许调色板改动");
        assert_eq!(
            upgrade.tree.layers().ops()[0].target,
            target,
            "调色板-only 帧不得更换 target 桶"
        );
        assert!(
            upgrade
                .tree
                .chunks
                .order()
                .iter()
                .all(|chunk| upgrade.scene().chunk_primitives(*chunk).is_some()),
            "调色板-only 帧不得丢失 chunk"
        );
    }

    #[test]
    fn a_nested_layer_group_counts_as_one_op_in_its_parent_layer() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let outer = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .build(&mut h.tree, root)
            .expect("outer");
        let inner_a = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(0.0), px(0.0), px(40.0), px(30.0)))
            .paint(overlapping_paint())
            .build(&mut h.tree, outer)
            .expect("inner_a");
        let inner_b = NodeBuilder::boxed()
            .layout_override(LogicalRect::new(px(10.0), px(10.0), px(40.0), px(30.0)))
            .paint(overlapping_paint())
            .build(&mut h.tree, outer)
            .expect("inner_b");
        layout_all(&mut h.tree);
        set_layout(
            &mut h.tree,
            inner_a,
            LogicalRect::new(px(0.0), px(0.0), px(40.0), px(30.0)),
        );
        set_layout(
            &mut h.tree,
            inner_b,
            LogicalRect::new(px(10.0), px(10.0), px(40.0), px(30.0)),
        );
        fade(&mut h, outer, 0.5);
        fade(&mut h, inner_a, 0.5);
        fade(&mut h, inner_b, 0.5);
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 3, "两个子层 + 一个父层");
        assert_eq!(layers[0].depth, 1, "子层在父层内（后序：子在前）");
        assert_eq!(layers[1].depth, 1);
        assert_eq!(layers[2].depth, 0, "父层是最外层");
        assert_eq!(layers[2].nested, 2, "子层各折叠为父层的 1 个 op");
        assert_eq!(layers[2].parent, 0, "父层是最外层（没有层祖先）");
        assert_eq!(
            layers[0].parent,
            layers[2].effect.index() + 1,
            "子层必须指向父层的层槽"
        );
        assert_eq!(layers[1].parent, layers[2].effect.index() + 1);
        assert!(layers[2].content.is_empty(), "父层没有直接内容 chunk");
        assert_eq!(layers[0].content.len(), 1);
        assert_eq!(layers[1].content.len(), 1);
        assert_eq!(layers[2].composite, 0.5);
        let effect_of = |h: &Harness, node: NodeId| {
            let chunk = h.tree.chunk_of(node).expect("chunk");
            let stored = h.scene().get(chunk).expect("stored");
            h.tree.chains().chain_effect(stored.chain)
        };
        assert_eq!(layers[0].effect, effect_of(&h, inner_a), "后序：子层在前");
        assert_eq!(layers[1].effect, effect_of(&h, inner_b));
        assert_eq!(
            layers[0].content[0].chunk,
            h.tree.chunk_of(inner_a).expect("chunk"),
            "子层内容 = 自己的 chunk"
        );
        assert_eq!(
            layers[0].base,
            h.scene()
                .get(h.tree.chunk_of(inner_a).expect("chunk"))
                .expect("stored")
                .chain,
            "layer_base = 层组自身的 chain"
        );
    }

    #[test]
    fn a_nested_scaled_layer_keeps_its_own_composite_slot() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let outer = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("outer");
        let inner = NodeBuilder::boxed()
            .style(fixed_style(80.0, 80.0))
            .paint(with_white())
            .build(&mut h.tree, outer)
            .expect("inner");
        let child = NodeBuilder::boxed()
            .style(fixed_style(40.0, 40.0))
            .paint(with_white())
            .build(&mut h.tree, inner)
            .expect("child");
        set_layout(
            &mut h.tree,
            outer,
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
        );
        set_layout(
            &mut h.tree,
            inner,
            LogicalRect::new(px(10.0), px(10.0), px(80.0), px(80.0)),
        );
        set_layout(
            &mut h.tree,
            child,
            LogicalRect::new(px(20.0), px(20.0), px(40.0), px(40.0)),
        );
        fade(&mut h, outer, 0.5);
        assert!(h.tree.set_animated_scale(inner, Vec2::splat(0.75)));
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 2, "父 α 层 + 内层 scale 层");
        assert_eq!(layers[0].depth, 1, "后序：内层先于父层");
        assert_eq!(layers[1].depth, 0);
        assert_eq!(layers[1].composite, 0.5, "父层 α 只合成一次");
        assert_eq!(layers[1].nested, 1, "内层折叠为父层的 1 个 op");
        assert_eq!(
            layers[0].parent,
            layers[1].effect.index() + 1,
            "内层必须指向父层的层槽"
        );
        assert_eq!(
            layers[0].composite, 1.0,
            "内层 α 只乘自己的，父 α 由父层合成"
        );
        assert!(
            !layers[0].transform.is_none(),
            "内层 scale 必须有自己的合成槽位"
        );
        assert_eq!(
            h.tree
                .chains()
                .palettes()
                .transform_scale(layers[0].transform),
            Vec2::splat(0.75)
        );
        assert_eq!(layers[0].pivot, [10.0, 10.0], "内层枢轴 = 自己的布局原点");
        assert_eq!(
            h.tree
                .chains()
                .palettes()
                .transform_scale(layers[1].transform),
            Vec2::ONE,
            "父层没有 scale，合成缩放必须恒 1"
        );
        let child_quad = chunk_primitives(&h, child);
        let Primitive::Quad(quad) = &child_quad[0] else {
            panic!("子节点必须是 Quad");
        };
        assert_eq!(
            quad.bounds,
            h.tree.get(child).expect("child").layout().bounds,
            "内层内容不得烘焙 scale"
        );
    }

    #[test]
    fn an_animated_scale_on_a_container_becomes_a_composite_and_stops_baking() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group)
            .expect("child");
        layout_all(&mut h.tree);
        let group_bounds = h.tree.get(group).expect("group").layout().bounds;
        let child_bounds = h.tree.get(child).expect("child").layout().bounds;
        assert!(h.tree.set_animated_scale(group, Vec2::splat(1.5)));
        h.tree.force_full_paint();
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 1, "有子节点的 scale 动画必须强制 Layer 通道");
        let layer = &layers[0];
        assert!(
            !layer.transform.is_none(),
            "合成缩放必须走 TransformPalette 槽位"
        );
        assert_eq!(
            h.tree.chains().palettes().transform_scale(layer.transform),
            Vec2::splat(1.5),
            "调色板 sx/sy 必须接合成"
        );
        assert_eq!(
            layer.pivot,
            [group_bounds.origin.x.value(), group_bounds.origin.y.value()],
            "缩放枢轴 = 组节点的布局原点"
        );
        let entry = h.tree.layer_scale(group).expect("层缩放槽位");
        assert_eq!(entry.transform, layer.transform);
        assert_eq!(entry.pivot, group_bounds.origin);
        let primitives = chunk_primitives(&h, group);
        let Primitive::Quad(quad) = &primitives[0] else {
            panic!("组的背景必须是 Quad");
        };
        assert_eq!(
            quad.bounds, group_bounds,
            "强制 Layer 后组自身 chunk 不得再烘焙 scale"
        );
        let child_primitives = chunk_primitives(&h, child);
        let Primitive::Quad(child_quad) = &child_primitives[0] else {
            panic!("子节点的背景必须是 Quad");
        };
        assert_eq!(
            child_quad.bounds, child_bounds,
            "子节点内容同样不烘焙 scale"
        );
        assert_eq!(
            layer.content.len(),
            2,
            "层内容 = 组自身 chunk + 子节点 chunk"
        );

        assert!(h.tree.set_animated_scale(group, Vec2::splat(1.0)));
        h.tree.force_full_paint();
        let _ = h.paint();
        assert!(
            h.tree.layer_scale(group).is_none(),
            "scale 回到 1 必须释放合成槽位（层退化为普通组）"
        );
        assert!(
            h.tree.layers().ops().is_empty(),
            "没有 α/重叠/cache 的普通组不得留层"
        );
    }

    #[test]
    fn a_non_uniform_scale_on_a_container_composites_per_axis_and_stops_baking() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(80.0, 80.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group)
            .expect("child");
        layout_all(&mut h.tree);
        let group_bounds = h.tree.get(group).expect("group").layout().bounds;
        let child_bounds = h.tree.get(child).expect("child").layout().bounds;
        assert!(h.tree.set_animated_scale(group, Vec2::new(0.5, 1.5)));
        h.tree.force_full_paint();
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 1, "非均匀 scale 必须强制 Layer 通道");
        let layer = &layers[0];
        assert_eq!(
            h.tree.chains().palettes().transform_scale(layer.transform),
            Vec2::new(0.5, 1.5),
            "层合成调色板必须逐轴携带 sx/sy"
        );
        assert_eq!(
            layer.pivot,
            [group_bounds.origin.x.value(), group_bounds.origin.y.value()],
            "非均匀缩放的枢轴仍是组布局原点"
        );
        assert_eq!(
            layer.target,
            crate::render::layer::LayerTarget::bucket(group_bounds, h.scale),
            "层 target 桶由 1:1 内容包围盒决定（与缩放无关）"
        );
        let primitives = chunk_primitives(&h, group);
        let Primitive::Quad(quad) = &primitives[0] else {
            panic!("组的背景必须是 Quad");
        };
        assert_eq!(
            quad.bounds, group_bounds,
            "组自身 chunk 不得烘焙非均匀 scale"
        );
        let child_primitives = chunk_primitives(&h, child);
        let Primitive::Quad(child_quad) = &child_primitives[0] else {
            panic!("子节点背景必须是 Quad");
        };
        assert_eq!(
            child_quad.bounds, child_bounds,
            "子节点 chunk 不得烘焙非均匀 scale"
        );

        assert!(h.tree.set_animated_scale(group, Vec2::ONE));
        h.tree.force_full_paint();
        let _ = h.paint();
        assert!(
            h.tree.layer_scale(group).is_none(),
            "非均匀 scale 回到 1 必须释放合成槽位"
        );
    }

    #[test]
    fn a_non_uniform_scale_on_a_leaf_forces_a_composite_layer() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let leaf = NodeBuilder::boxed()
            .style(fixed_style(40.0, 40.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("leaf");
        layout_all(&mut h.tree);
        let bounds = h.tree.get(leaf).expect("leaf").layout().bounds;
        assert!(h.tree.set_animated_scale(leaf, Vec2::new(0.5, 1.5)));
        h.tree.force_full_paint();
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 1, "叶子非均匀缩放必须走离屏层合成");
        let layer = &layers[0];
        assert_eq!(
            h.tree.chains().palettes().transform_scale(layer.transform),
            Vec2::new(0.5, 1.5)
        );
        assert_eq!(layer.content.len(), 1, "叶子的层内容必须包含它自己的 chunk");
        assert_eq!(
            layer.target,
            crate::render::layer::LayerTarget::bucket(bounds, h.scale),
            "叶子层 target 桶由 1:1 内容包围盒决定"
        );
        let primitives = chunk_primitives(&h, leaf);
        let Primitive::Quad(quad) = &primitives[0] else {
            panic!("叶子的背景必须是 Quad");
        };
        assert_eq!(quad.bounds, bounds, "叶子内容不得烘焙非均匀 scale");

        assert!(h.tree.set_animated_scale(leaf, Vec2::splat(2.0)));
        h.tree.force_full_paint();
        let _ = h.paint();
        assert!(
            h.tree.layer_scale(leaf).is_none(),
            "均匀 scale 的叶子仍走 chunk 调色板（不建层）"
        );
        let chunk = h.tree.chunk_of(leaf).expect("leaf chunk");
        let index = h.tree.chunks.chunk_translate(chunk);
        assert_eq!(
            h.tree.chains().scale_at(index),
            Some(Vec2::splat(2.0)),
            "均匀 scale 的叶子继续走 chunk 调色板缩放"
        );
    }

    #[test]
    fn nested_uniform_and_non_uniform_scales_become_two_nested_layers() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let outer = NodeBuilder::boxed()
            .style(fixed_style(80.0, 80.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("outer");
        let inner = NodeBuilder::boxed()
            .style(fixed_style(40.0, 40.0))
            .paint(with_white())
            .build(&mut h.tree, outer)
            .expect("inner");
        let leaf = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, inner)
            .expect("leaf");
        layout_all(&mut h.tree);
        let inner_bounds = h.tree.get(inner).expect("inner").layout().bounds;
        let leaf_bounds = h.tree.get(leaf).expect("leaf").layout().bounds;
        assert!(h.tree.set_animated_scale(outer, Vec2::splat(2.0)));
        assert!(h.tree.set_animated_scale(inner, Vec2::new(0.5, 1.5)));
        h.tree.force_full_paint();
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 2, "均匀外层 × 非均匀内层必须是两层嵌套");
        let palette = h.tree.chains().palettes();
        let inner_layer = layers
            .iter()
            .find(|layer| palette.transform_scale(layer.transform) == Vec2::new(0.5, 1.5))
            .expect("非均匀内层");
        let outer_layer = layers
            .iter()
            .find(|layer| palette.transform_scale(layer.transform) == Vec2::splat(2.0))
            .expect("均匀外层");
        assert_eq!(
            inner_layer.parent,
            outer_layer.effect.index() + 1,
            "内层必须折叠进外层的层 op"
        );
        assert_eq!(
            inner_layer.pivot,
            [inner_bounds.origin.x.value(), inner_bounds.origin.y.value()]
        );
        assert_eq!(
            inner_layer.target,
            crate::render::layer::LayerTarget::bucket(inner_layer.bounds, h.scale),
            "非均匀内层 target 仍是 1:1 内容桶"
        );
        let inner_quad = chunk_primitives(&h, inner);
        let Primitive::Quad(quad) = &inner_quad[0] else {
            panic!("内层背景必须是 Quad");
        };
        assert_eq!(quad.bounds, inner_bounds, "内层内容不烘焙非均匀 scale");
        let leaf_quad = chunk_primitives(&h, leaf);
        let Primitive::Quad(quad) = &leaf_quad[0] else {
            panic!("叶子背景必须是 Quad");
        };
        assert_eq!(quad.bounds, leaf_bounds, "叶子内容不烘焙祖先非均匀 scale");
    }

    #[test]
    fn an_animated_translate_on_a_container_becomes_a_composite_and_stops_baking() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group)
            .expect("child");
        layout_all(&mut h.tree);
        let group_bounds = h.tree.get(group).expect("group").layout().bounds;
        let child_bounds = h.tree.get(child).expect("child").layout().bounds;
        let offset = LogicalPoint::new(px(12.0), px(-4.0));
        assert!(h.tree.set_animated_translate(group, offset));
        h.tree.force_full_paint();
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 1, "有子节点的 translate 必须强制 Layer 通道");
        let layer = &layers[0];
        assert!(
            !layer.transform.is_none(),
            "组平移必须走 TransformPalette 槽位"
        );
        let palettes = h.tree.chains().palettes();
        assert_eq!(
            palettes.transform_scale(layer.transform),
            Vec2::splat(1.0),
            "纯平移不得引入合成缩放"
        );
        assert_eq!(
            palettes.composite_translate(layer.transform),
            [12.0, -4.0],
            "调色板 tx/ty 必须是组平移的设备像素值"
        );
        let [tx, ty, sx, sy] =
            palettes.composite_transform(layer.transform, layer.pivot, [0.0, 0.0]);
        assert_eq!(
            (tx, ty, sx, sy),
            (12.0, -4.0, 1.0, 1.0),
            "合成 quad 的 tx/ty 必须含组平移（平移只施加一次）"
        );
        let entry = h.tree.layer_scale(group).expect("层合成槽位");
        assert_eq!(entry.transform, layer.transform);
        assert_eq!(
            entry.pivot,
            LogicalPoint::new(group_bounds.origin.x, group_bounds.origin.y)
        );
        let Primitive::Quad(quad) = &chunk_primitives(&h, group)[0] else {
            panic!("组的背景必须是 Quad");
        };
        assert_eq!(
            quad.bounds, group_bounds,
            "强制 Layer 后组自身 chunk 不得烘焙 translate"
        );
        let Primitive::Quad(child_quad) = &chunk_primitives(&h, child)[0] else {
            panic!("子节点的背景必须是 Quad");
        };
        assert_eq!(
            child_quad.bounds, child_bounds,
            "子节点内容同样不得烘焙 translate"
        );
        assert_eq!(
            layer.content.len(),
            2,
            "层内容 = 组自身 chunk + 子节点 chunk"
        );

        assert!(h.tree.set_animated_translate(group, LogicalPoint::ZERO));
        h.tree.force_full_paint();
        let _ = h.paint();
        assert!(
            h.tree.layer_scale(group).is_none(),
            "translate 回到 0 必须释放合成槽位（层退化为普通组）"
        );
        assert!(
            h.tree.layers().ops().is_empty(),
            "没有 α/重叠/cache 的普通组不得留层"
        );
    }

    #[test]
    fn a_popup_scale_and_an_animated_scale_compose_into_one_pivot() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group");
        let _child = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group)
            .expect("child");
        layout_all(&mut h.tree);
        let group_bounds = h.tree.get(group).expect("group").layout().bounds;
        let origin = group_bounds.origin;
        let pivot = LogicalPoint::new(px(90.0), px(100.0));
        h.tree.set_popup_transform(
            group,
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::ZERO,
                opacity: 1.0,
                scale: 0.9,
                pivot,
                blocked: false,
            }),
        );
        assert!(h.tree.set_animated_scale(group, Vec2::splat(0.8)));
        h.tree.force_full_paint();
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(
            layers.len(),
            1,
            "popup scale 与 animated scale 必须合并在同一合成层"
        );
        let layer = &layers[0];
        let combined = 0.9f32 * 0.8;
        assert_eq!(
            h.tree.chains().palettes().transform_scale(layer.transform),
            Vec2::splat(combined),
            "调色板 sx/sy 必须是两个缩放的乘积"
        );
        let residual_x = pivot.x.value() * (1.0 - 0.9) + 0.9 * origin.x.value() * (1.0 - 0.8);
        let residual_y = pivot.y.value() * (1.0 - 0.9) + 0.9 * origin.y.value() * (1.0 - 0.8);
        assert_eq!(
            layer.pivot,
            [residual_x / (1.0 - combined), residual_y / (1.0 - combined)],
            "两个枢轴必须按仿射复合（popup 在外、动画在内）合并成单一枢轴"
        );
        assert_eq!(
            h.tree
                .chains()
                .palettes()
                .composite_translate(layer.transform),
            [0.0, 0.0],
            "没有动画平移时调色板平移只承担枢轴补偿"
        );
        assert_eq!(
            h.tree.chains().palettes().composite_transform(
                layer.transform,
                [layer.pivot[0], layer.pivot[1]],
                [0.0, 0.0]
            )[..2],
            [
                (layer.pivot[0]) * (1.0 - combined),
                (layer.pivot[1]) * (1.0 - combined)
            ],
            "合成 quad 的 tx/ty 必须是合并枢轴的补偿"
        );
    }

    #[test]
    fn a_popup_scale_composes_a_non_uniform_animated_scale_per_axis() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group");
        let _child = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group)
            .expect("child");
        layout_all(&mut h.tree);
        let origin = h.tree.get(group).expect("group").layout().bounds.origin;
        let pivot = LogicalPoint::new(px(90.0), px(100.0));
        h.tree.set_popup_transform(
            group,
            Some(crate::node::tree::PopupTransform {
                offset: LogicalPoint::ZERO,
                opacity: 1.0,
                scale: 0.5,
                pivot,
                blocked: false,
            }),
        );
        assert!(h.tree.set_animated_scale(group, Vec2::new(2.0, 0.5)));
        h.tree.force_full_paint();
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 1, "popup 与非均匀动画缩放必须合并在同一层");
        let layer = &layers[0];
        assert_eq!(
            h.tree.chains().palettes().transform_scale(layer.transform),
            Vec2::new(1.0, 0.25),
            "逐轴乘积为 (0.5×2.0, 0.5×0.5)"
        );
        let residual_y = pivot.y.value() * (1.0 - 0.5) + 0.5 * origin.y.value() * (1.0 - 0.5);
        assert_eq!(
            layer.pivot,
            [pivot.x.value(), residual_y / (1.0 - 0.25)],
            "一轴合并为 1 时该轴枢轴不参与补偿，另一轴仍必须解出独立枢轴"
        );
        let words = h.tree.chains().palettes().composite_transform(
            layer.transform,
            [layer.pivot[0], layer.pivot[1]],
            [0.0, 0.0],
        );
        assert_eq!(words[0], 0.0, "sx=1 轴的枢轴补偿必须为 0");
        assert_eq!(
            words[1],
            layer.pivot[1] * (1.0 - 0.25),
            "sy 轴的枢轴补偿必须逐轴独立"
        );
    }

    #[test]
    fn a_popup_scale_with_offset_composites_once_about_its_pivot() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let group = NodeBuilder::boxed()
            .style(fixed_style(100.0, 100.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("group");
        let child = NodeBuilder::boxed()
            .style(fixed_style(20.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, group)
            .expect("child");
        set_layout(
            &mut h.tree,
            group,
            LogicalRect::new(px(40.0), px(50.0), px(100.0), px(100.0)),
        );
        set_layout(
            &mut h.tree,
            child,
            LogicalRect::new(px(40.0), px(50.0), px(20.0), px(20.0)),
        );
        let offset = LogicalPoint::new(px(7.0), px(-3.0));
        let pivot = LogicalPoint::new(px(90.0), px(100.0));
        h.tree.set_popup_transform(
            group,
            Some(crate::node::tree::PopupTransform {
                offset,
                opacity: 0.5,
                scale: 0.75,
                pivot,
                blocked: false,
            }),
        );
        let _ = h.paint();
        let layers = h.tree.layers().ops();
        assert_eq!(layers.len(), 1, "popup scale 组必须强制 Layer 通道");
        let layer = &layers[0];
        assert_eq!(
            h.tree.chains().palettes().transform_scale(layer.transform),
            Vec2::splat(0.75),
            "层合成槽位必须写入 popup scale"
        );
        assert_eq!(
            layer.pivot,
            [pivot.x.value(), pivot.y.value()],
            "合成枢轴 = popup 枢轴（不是布局原点）"
        );
        assert_eq!(layer.composite, 0.5, "popup α 只合成一次");
        let entry = h.tree.layer_scale(group).expect("层缩放槽位");
        assert_eq!(entry.transform, layer.transform);
        assert_eq!(entry.pivot, pivot);
        let group_primitives = chunk_primitives(&h, group);
        let Primitive::Quad(quad) = &group_primitives[0] else {
            panic!("组的背景必须是 Quad");
        };
        assert_eq!(
            quad.bounds,
            LogicalRect::new(px(47.0), px(47.0), px(100.0), px(100.0)),
            "popup offset 只施加一次、内容不烘焙 scale"
        );
        let child_primitives = chunk_primitives(&h, child);
        let Primitive::Quad(child_quad) = &child_primitives[0] else {
            panic!("子节点的背景必须是 Quad");
        };
        assert_eq!(
            child_quad.bounds,
            LogicalRect::new(px(47.0), px(47.0), px(20.0), px(20.0)),
            "子节点内容同样不烘焙 scale，且不重复施加 offset"
        );
        assert_eq!(layer.content.len(), 2, "层内容 = 组 + 子节点");
    }

    #[test]
    fn an_alpha_only_change_republishes_the_composite_without_new_layer_ops() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(40.0, 30.0))
            .paint(overlapping_paint())
            .build(&mut h.tree, root)
            .expect("node");
        layout_all(&mut h.tree);
        fade(&mut h, node, 0.5);
        let _ = h.paint();
        let before = h.tree.layers().ops()[0].clone();
        fade(&mut h, node, 0.25);
        let _ = h.paint_incremental_work();
        let after = h.tree.layers().ops()[0].clone();
        assert_eq!(after.composite, 0.25, "α 数值只改 composite");
        assert_eq!(after.content, before.content, "α 变化不得重画层内容");
        assert_eq!(after.target, before.target, "α 变化不得换桶");
        assert_eq!(after.effect, before.effect, "α 变化不得换 effect/chain");
    }
    #[test]
    fn a_layer_alpha_of_zero_keeps_the_group_but_drops_the_target() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(40.0, 30.0))
            .paint(overlapping_paint())
            .build(&mut h.tree, root)
            .expect("node");
        layout_all(&mut h.tree);
        fade(&mut h, node, 0.5);
        let _ = h.paint();
        let effect = h.tree.layers().ops()[0].effect;
        let before = h
            .tree
            .chains()
            .effect_node(effect)
            .expect("effect")
            .content_epoch;
        assert!(!h.tree.layers().ops()[0].target.is_none());

        fade(&mut h, node, 0.0);
        let _ = h.paint();
        let layer = &h.tree.layers().ops()[0];
        assert_eq!(layer.composite, 0.0, "Layer α=0 时组仍然存在（INV-A6）");
        assert!(layer.target.is_none(), "α=0 ⇒ 不分配 target（INV-A6）");
        assert_ne!(
            h.tree
                .chains()
                .effect_node(effect)
                .expect("effect")
                .content_epoch,
            before,
            "α 跨 0 是结构变化 ⇒ content_epoch 递增"
        );
    }

    #[test]
    fn an_effect_without_bounds_falls_back_to_repaint_instead_of_a_palette_only_update() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let node = NodeBuilder::boxed()
            .style(fixed_style(40.0, 30.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("node");
        layout_all(&mut h.tree);
        fade(&mut h, node, 0.5);
        let _ = h.paint();
        let chain = h.tree.render_slots[node.index() as usize].chain;
        let effect = h.tree.chains().chain_effect(chain);
        assert!(
            h.tree
                .chains_mut()
                .set_effect_content(effect, LogicalRect::default(), 0, 0),
            "前置：把调色板效果的包围盒清空（效果路径无法产生 damage）"
        );
        h.tree.clear_all_dirty_for_test();

        fade(&mut h, node, 0.25);

        assert!(
            !h.tree.has_effect_work(),
            "空 bounds 不得走调色板快路径（否则只更新 α 却无 damage，帧退化为 Idle）"
        );
        assert!(
            h.tree.has_paint_work(),
            "必须落回重绘路径，重建 chunk 以消除旧 α 残留"
        );
        let report = h.paint_incremental_work();
        assert!(report.rebuilt > 0, "重绘路径必须重建 chunk");
        assert!(!h.tree.has_effect_work());
        assert_eq!(
            h.tree.chains().effect_alpha(effect).local,
            0.25,
            "重绘后调色板的 α 必须是新值（无旧 α 残留）"
        );
    }

    #[test]
    fn display_none_container_clears_descendant_chunks_and_restores_on_show() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let container = NodeBuilder::boxed()
            .style(fixed_style(60.0, 20.0))
            .paint(with_white())
            .build(&mut h.tree, root)
            .expect("挂载容器");
        let child = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, container)
            .expect("挂载子节点");
        layout_all(&mut h.tree);
        let _ = h.paint();
        assert!(!h.scene().is_empty(), "前置：容器与子节点都已绘制");

        let mut style = h.tree.get(container).expect("容器").style().clone();
        style.display(taffy::style::Display::None);
        h.tree.set_style(container, style).expect("容器存在");
        layout_all(&mut h.tree);
        let _ = h.paint();
        assert!(h.scene().is_empty(), "display:none 子树不得留下任何图元");
        assert!(
            chunk_primitives(&h, child).is_empty(),
            "子节点 chunk 必须清空"
        );

        let mut style = h.tree.get(container).expect("容器").style().clone();
        style.display(taffy::style::Display::Flex);
        h.tree.set_style(container, style).expect("容器存在");
        layout_all(&mut h.tree);
        let _ = h.paint();
        assert!(
            !chunk_primitives(&h, child).is_empty(),
            "恢复显示后子节点必须重新发射图元"
        );
    }

    #[test]
    fn an_empty_clip_culls_descendant_primitives() {
        let mut h = Harness::new();
        let root = h.tree.root();
        let mut style = fixed_style(60.0, 20.0);
        style.clip = crate::paint::style::Clip::Bounds;
        let clipped = NodeBuilder::boxed()
            .style(style)
            .build(&mut h.tree, root)
            .expect("挂载 clip 容器");
        let child = NodeBuilder::boxed()
            .style(fixed_style(10.0, 10.0))
            .paint(with_white())
            .build(&mut h.tree, clipped)
            .expect("挂载子节点");
        layout_all(&mut h.tree);
        let _ = h.paint();
        assert!(
            !chunk_primitives(&h, child).is_empty(),
            "前置：clip 容器有面积时子节点可见"
        );

        let zero = crate::node::tree::LayoutBox {
            bounds: LogicalRect::new(px(0.0), px(0.0), px(0.0), px(0.0)),
            border: crate::math::LogicalEdges::ZERO,
        };
        let _ = h.tree.set_layout_for_test(clipped, zero);
        let _ = h.tree.mark_subtree_paint(clipped);
        let _ = h.paint();
        assert!(
            chunk_primitives(&h, child).is_empty(),
            "clip 容器零面积时子节点不得生成图元（旧实现会留下被完全裁剪的图元）"
        );
        assert!(h.scene().is_empty(), "完全裁剪后场景必须为空");
    }
}

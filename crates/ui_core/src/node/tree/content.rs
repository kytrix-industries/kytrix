use std::sync::Arc;

use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{BakedGeometryChunk, NodeKind, NodeTree, dirty};
#[cfg(test)]
use crate::paint::style::Style;
use crate::{
    error::EngineError,
    interaction::{NodeInteraction, ScrollSlot, VirtualSlot},
    math::{LogicalPoint, LogicalPx, LogicalRect, LogicalSize, Transform, px},
    node::{
        dependency::ReadCtx,
        id::{NodeId, NodeSlot},
        signal::SignalId,
    },
    paint::{extent::PaintedExtent, geometry::GeometryId, scene::ChunkId, style::StylePatch},
    text::TextContent,
};

pub(crate) const SCROLL_LAYER_TARGET_BUDGET_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) const SCROLL_TILE_HEIGHT: f32 = 512.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ScrollLayerMode {
    None,
    Single,
    Tiled { tiles: u32, tile_height: f32 },
}

pub(crate) fn scroll_layer_eligible(
    tree: &NodeTree,
    node: NodeId,
    scale: crate::math::DevicePixelRatio,
) -> bool {
    scroll_layer_mode(tree, node, scale) != ScrollLayerMode::None
}

pub(crate) fn scroll_layer_mode(
    tree: &NodeTree,
    node: NodeId,
    scale: crate::math::DevicePixelRatio,
) -> ScrollLayerMode {
    let mode = scroll_layer_self_mode(tree, node, scale);
    if mode == ScrollLayerMode::None {
        return ScrollLayerMode::None;
    }
    let mut cursor = tree.parent(node);
    while let Some(ancestor) = cursor {
        if tree.scroll_slot(ancestor).is_some()
            && scroll_layer_self_mode(tree, ancestor, scale) == ScrollLayerMode::None
        {
            return ScrollLayerMode::None;
        }
        cursor = tree.parent(ancestor);
    }
    mode
}

fn scroll_layer_self_mode(
    tree: &NodeTree,
    node: NodeId,
    scale: crate::math::DevicePixelRatio,
) -> ScrollLayerMode {
    if tree.cache_mode(node) != crate::node::cache::CacheMode::None {
        return ScrollLayerMode::None;
    }
    let Some(slot) = tree.scroll_slot(node) else {
        return ScrollLayerMode::None;
    };
    if slot.content.width.value() <= 0.0 || slot.content.height.value() <= 0.0 {
        return ScrollLayerMode::None;
    }
    let Some(target) = tree.arena.get(node) else {
        return ScrollLayerMode::None;
    };
    if !matches!(target.kind(), NodeKind::Box) || tree.children(node).is_empty() {
        return ScrollLayerMode::None;
    }
    let patch = target.style_patch();
    if patch.opacity.is_some_and(|value| value != 1.0) || patch.focus_ring.is_some() {
        return ScrollLayerMode::None;
    }
    let patch_paint = patch
        .background
        .is_some_and(|color| !color.is_transparent())
        || patch.border.is_some();
    let spec_paint = target.paint_spec().is_some_and(|spec| {
        !spec.background.is_transparent()
            || spec.border.is_some()
            || spec.gradient.is_some()
            || !spec.shadows.is_empty()
    });
    if patch_paint || spec_paint {
        return ScrollLayerMode::None;
    }
    if tree.animated_scale_at(node.index() as usize) != crate::math::Vec2::ONE
        || tree.animated_translate_at(node.index() as usize) != LogicalPoint::ZERO
        || tree.layer_scale(node).is_some()
    {
        return ScrollLayerMode::None;
    }
    if let Some(transform) = tree.popup_transform(node)
        && (transform.paint_scale() != 1.0 || transform.opacity < 1.0)
    {
        return ScrollLayerMode::None;
    }
    if !tree.subtree_has_screen_baked(node) {
        return ScrollLayerMode::None;
    }
    let viewport = crate::interaction::scroll::viewport(tree, node);
    let content = LogicalRect::new(
        viewport.origin.x,
        viewport.origin.y,
        slot.content.width,
        slot.content.height,
    );
    if crate::render::layer::LayerTarget::bucket(content, scale).physical_bytes()
        <= SCROLL_LAYER_TARGET_BUDGET_BYTES
    {
        return ScrollLayerMode::Single;
    }
    tiled_scroll_layer_mode(tree, node, slot, viewport, scale)
}

fn tiled_scroll_layer_mode(
    tree: &NodeTree,
    node: NodeId,
    slot: ScrollSlot,
    viewport: LogicalRect,
    scale: crate::math::DevicePixelRatio,
) -> ScrollLayerMode {
    let tile_height = SCROLL_TILE_HEIGHT;
    let tiles = (slot.content.height.value() / tile_height).ceil() as u32;
    if tiles == 0 || tiles as usize > crate::render::layer::SCROLL_TILE_MAX_TARGETS {
        return ScrollLayerMode::None;
    }
    let mut bytes = 0u64;
    for tile in 0..tiles {
        let top = tile as f32 * tile_height;
        let height = (slot.content.height.value() - top).min(tile_height);
        let rect = LogicalRect::new(
            viewport.origin.x,
            px(viewport.origin.y.value() + top),
            slot.content.width,
            px(height),
        );
        bytes = bytes.saturating_add(
            crate::render::layer::LayerTarget::bucket(rect, scale).physical_bytes(),
        );
    }
    if bytes > crate::render::layer::LAYER_POOL_BUDGET_BYTES {
        return ScrollLayerMode::None;
    }
    for child in tree.children_ids(node) {
        let local = tree
            .subtree_bounds(child)
            .translate(LogicalPoint::new(-viewport.origin.x, -viewport.origin.y));
        if local.origin.x.value() < 0.0 || local.origin.y.value() < 0.0 {
            return ScrollLayerMode::None;
        }
        if local.max().x.value() > slot.content.width.value()
            || local.max().y.value() > slot.content.height.value()
        {
            return ScrollLayerMode::None;
        }
        let start = (local.origin.y.value() / tile_height).floor() as u32;
        let end = ((local.max().y.value() - 0.001) / tile_height).floor() as u32;
        if start != end {
            return ScrollLayerMode::None;
        }
    }
    ScrollLayerMode::Tiled { tiles, tile_height }
}

pub(crate) fn text_content(tree: &NodeTree, node: NodeId) -> Option<&TextContent> {
    tree.arena.get(node).and_then(|target| target.kind().text())
}

pub(crate) fn editable(tree: &NodeTree, node: NodeId) -> Option<&crate::text_edit::EditableText> {
    tree.get(node).ok()?;
    tree.editable_slots
        .get(node.index() as usize)
        .and_then(|slot| slot.as_deref())
}

pub(crate) fn editable_mut(
    tree: &mut NodeTree,
    node: NodeId,
) -> Option<&mut crate::text_edit::EditableText> {
    tree.get(node).ok()?;
    tree.editable_slots
        .get_mut(node.index() as usize)
        .and_then(|slot| slot.as_deref_mut())
}

pub(crate) fn set_canvas(
    tree: &mut NodeTree,
    node: NodeId,
    canvas: crate::paint::canvas::Canvas,
) -> bool {
    let Some(target) = tree.arena.get_mut(node) else {
        return false;
    };
    let Some(NodeKind::Canvas(existing)) = target.kind_mut() else {
        return false;
    };
    let fresh = Arc::new(canvas);
    let previous = std::mem::replace(existing, Arc::clone(&fresh));
    target.bump_canvas_generation();
    for geometry in canvas_geometry_ids(&previous) {
        unbind_geometry_node(tree, geometry, node);
    }
    for geometry in canvas_geometry_ids(&fresh) {
        bind_geometry_node(tree, geometry, node);
    }
    tree.mark_subtree_paint(node);
    true
}

pub(crate) fn canvas(tree: &NodeTree, node: NodeId) -> Option<&Arc<crate::paint::canvas::Canvas>> {
    tree.arena.get(node).and_then(|target| target.canvas())
}

pub(crate) fn canvas_geometry_ids(
    canvas: &crate::paint::canvas::Canvas,
) -> SmallVec<[GeometryId; 2]> {
    let mut ids: SmallVec<[GeometryId; 2]> = SmallVec::new();
    for primitive in canvas.primitives() {
        let id = match primitive {
            crate::paint::primitive::Primitive::Geometry(draw) => draw.id,
            crate::paint::primitive::Primitive::Path(path) => path.geometry,
            _ => continue,
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

pub(crate) fn set_text_content(tree: &mut NodeTree, node: NodeId, content: TextContent) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => match target.kind_mut() {
            Some(NodeKind::Text(existing)) => {
                **existing = content;
                tree.mark_text_dirty(node);
                true
            }
            _ => false,
        },
        None => false,
    }
}

pub(crate) fn mark_text_dirty_subtree(tree: &mut NodeTree, root: NodeId) -> usize {
    let mut stack = vec![root];
    let mut marked = 0usize;
    while let Some(current) = stack.pop() {
        if tree
            .arena
            .get(current)
            .is_some_and(|target| target.kind_tag().is_text())
        {
            tree.mark_text_dirty(current);
            marked += 1;
        }
        let children: Vec<NodeId> = tree.children_ids(current).collect();
        stack.extend(children);
    }
    marked
}

pub(crate) fn mark_text_dirty(tree: &mut NodeTree, node: NodeId) {
    tree.text_dirty.push(node);
}

pub(crate) fn take_text_dirty(tree: &mut NodeTree, out: &mut Vec<NodeId>) {
    tree.text_dirty.take_into(out);
}

pub(crate) fn text_dirty_pending(tree: &NodeTree, node: NodeId) -> bool {
    tree.text_dirty.contains(node)
}

#[cfg(test)]
pub(crate) fn text_node_memory_per_node(tree: &NodeTree) -> f64 {
    let nodes = tree.text_nodes();
    if nodes.is_empty() {
        return 0.0;
    }
    let mut bytes = 0usize;
    for node in nodes {
        let slot = tree.text_slot(*node).expect("text slot");
        let block_bytes = slot.block.as_ref().map_or(0, |_block| {
            std::mem::size_of::<crate::text::block::TextBlock>()
        });
        let paragraph_bytes = slot
            .block
            .as_ref()
            .map_or(0, |block| block.approx_paragraph_bytes());
        bytes += std::mem::size_of::<TextSlot>()
            + std::mem::size_of::<crate::text::ResolvedTextStyle>()
            + std::mem::size_of::<crate::text::keys::LayoutKey>()
            + 5 * std::mem::size_of::<usize>()
            + block_bytes
            + paragraph_bytes;
    }
    bytes as f64 / nodes.len() as f64
}

#[cfg(test)]
pub(crate) fn text_dirty_len(tree: &NodeTree) -> usize {
    tree.text_dirty.len()
}

pub(crate) fn mark_text_layout_dirty(tree: &mut NodeTree, node: NodeId) {
    tree.text_layout_dirty.push(node);
}

pub(crate) fn take_text_layout_dirty(tree: &mut NodeTree, out: &mut Vec<NodeId>) {
    tree.text_layout_dirty.take_into(out);
}

#[cfg(test)]
pub(crate) fn text_layout_dirty_len(tree: &NodeTree) -> usize {
    tree.text_layout_dirty.len()
}

pub(crate) fn mark_canvas_nodes_paint(tree: &mut NodeTree) -> usize {
    let nodes: Vec<NodeId> = tree.canvas_nodes().to_vec();
    let marked = nodes.len();
    for node in nodes {
        tree.mark_paint(node);
    }
    marked
}

pub(crate) fn invalidate_text_lines(tree: &mut NodeTree) -> usize {
    let nodes: Vec<NodeId> = tree.text_nodes().to_vec();
    let mut invalidated = 0;
    for node in nodes {
        let index = node.index() as usize;
        let Some(slot) = tree.text_slots.get_mut(index).and_then(Option::as_mut) else {
            continue;
        };
        if slot.laid() {
            invalidated += 1;
        }
        slot.laid_width_bits = 0;
        slot.generation = 0;
        slot.color_generation = 0;
        slot.flags = 0;
        if let Some(editable) = tree.editable_slots.get_mut(index).and_then(Option::as_mut) {
            editable.clear_placeholder_line();
        }
        tree.mark_text_dirty(node);
        tree.mark_text_layout_dirty(node);
        tree.mark_paint(node);
    }
    invalidated
}

pub(crate) fn invalidate_text_generations(tree: &mut NodeTree) -> usize {
    let nodes: Vec<NodeId> = tree.text_nodes().to_vec();
    let mut invalidated = 0;
    for node in nodes {
        let index = node.index() as usize;
        let Some(slot) = tree.text_slots.get_mut(index).and_then(Option::as_mut) else {
            continue;
        };
        if slot.laid() {
            invalidated += 1;
        }
        slot.laid_width_bits = 0;
        slot.generation = 0;
        slot.color_generation = 0;
        slot.flags = 0;
        if let Some(editable) = tree.editable_slots.get_mut(index).and_then(Option::as_mut) {
            editable.clear_placeholder_line();
        }
        tree.mark_text_layout_dirty(node);
        tree.mark_paint(node);
    }
    invalidated
}

pub(crate) fn install_text_block(
    tree: &mut NodeTree,
    node: NodeId,
    block: std::sync::Arc<crate::text::block::TextBlock>,
    shaped: Option<std::sync::Arc<crate::text::shape::ShapedText>>,
    layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
    explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
    dpi_epoch: u32,
    measured: LogicalSize,
) -> bool {
    let editable = tree.editable(node).is_some();
    let mut measure_slot: Option<std::sync::Arc<crate::text::block::TextBlockMeasure>> = None;
    let Some(target) = tree.arena.get_mut(node) else {
        return false;
    };
    let fixed_layout = target.layout_override().is_some();
    let previous = target.text_measured_size();
    let size_changed = !fixed_layout
        && (previous.width.value().to_bits() != measured.width.value().to_bits()
            || previous.height.value().to_bits() != measured.height.value().to_bits());
    target.set_measure(if let Some(shaped) = shaped.clone() {
        Box::new(move |known, available| {
            if editable {
                shaped.measure_editable(known, available)
            } else {
                shaped.measure(known, available)
            }
        })
    } else {
        let measure = crate::text::block::TextBlockMeasure::from_block(&block);
        let weak = std::sync::Arc::downgrade(&measure);
        measure_slot = Some(measure);
        Box::new(move |known, available| {
            let Some(measure) = weak.upgrade() else {
                return LogicalSize::ZERO;
            };
            measure.measure(known, available, editable)
        })
    });
    target.set_text_measured_size(measured);

    let index = node.index() as usize;
    if tree.text_slots.len() <= index {
        tree.text_slots.resize_with(index + 1, || None);
    }
    let fresh = TextSlot {
        block: Some(block),
        shaped,
        measure: measure_slot,
        layout_key,
        explicit_style,
        laid_width_bits: 0,
        dpi_epoch,
        generation: 0,
        color_generation: 0,
        flags: 0,
    };
    match tree.text_slots.get_mut(index) {
        Some(slot) => *slot = Some(fresh),
        None => return false,
    }
    tree.mark_text_layout_dirty(node);

    tree.invalidate_caches_upwards(node);
    let _ = if size_changed {
        tree.mark_layout(node)
    } else {
        tree.mark_paint(node)
    };
    true
}

pub(crate) fn refresh_text_measure(
    tree: &mut NodeTree,
    node: NodeId,
    block: &std::sync::Arc<crate::text::block::TextBlock>,
) -> bool {
    let Some(slot) = tree.text_slot_mut(node) else {
        return false;
    };
    let Some(measure) = slot.measure.as_ref() else {
        return false;
    };
    measure.sync_full(block);
    true
}

pub(crate) fn reload_text_block_in_place(
    tree: &mut NodeTree,
    node: NodeId,
    block: std::sync::Arc<crate::text::block::TextBlock>,
    layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
    explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
    dpi_epoch: u32,
    measured: LogicalSize,
    edited_paragraph: usize,
) -> bool {
    if let Some(measure) = tree.text_slot(node).and_then(|slot| slot.measure.clone()) {
        measure.sync_edit(&block, edited_paragraph);
    }
    let Some(target) = tree.arena.get_mut(node) else {
        return false;
    };
    let fixed_layout = target.layout_override().is_some();
    let previous = target.text_measured_size();
    let size_changed = !fixed_layout
        && (previous.width.value().to_bits() != measured.width.value().to_bits()
            || previous.height.value().to_bits() != measured.height.value().to_bits());
    target.set_text_measured_size(measured);
    let Some(slot) = tree.text_slot_mut(node) else {
        return false;
    };
    slot.block = Some(block);
    slot.layout_key = layout_key;
    slot.explicit_style = explicit_style;
    slot.dpi_epoch = dpi_epoch;
    slot.laid_width_bits = 0;
    slot.generation = 0;
    slot.color_generation = 0;
    slot.flags = 0;
    tree.mark_text_layout_dirty(node);
    tree.invalidate_caches_upwards(node);
    let _ = if size_changed {
        tree.mark_layout(node)
    } else {
        tree.mark_paint(node)
    };
    true
}

#[cfg(test)]
fn test_shaped_for(content: &TextContent) -> std::sync::Arc<crate::text::shape::ShapedText> {
    std::sync::Arc::new(crate::text::shape::ShapedText::blank_for_text_test(
        content.text.clone(),
        crate::text::ResolvedTextStyle::resolve(&content.style),
    ))
}

#[cfg(test)]
fn test_font() -> parley::FontData {
    parley::FontData::new(
        parley::fontique::Blob::new(std::sync::Arc::new(Vec::<u8>::new())),
        0,
    )
}

#[cfg(test)]
fn test_layout(
    shaped: std::sync::Arc<crate::text::shape::ShapedText>,
    line: &crate::text::ShapedLine,
) -> crate::text::shape::GlyphLayout {
    use crate::text::shape::{
        GlyphLayout, LayoutDecoration, LayoutGlyph, LayoutGlyphRun, LayoutItem, LayoutLine,
        LayoutSpan, StyleSource,
    };
    let font = test_font();
    let font_size = shaped.style().size;
    let line_count = line.lines.len();
    let mut deco_total = 0usize;
    for shaped_line in &line.lines {
        deco_total += shaped_line.decorations.len();
    }
    let mut lines = Vec::with_capacity(line_count);
    let mut deco_index = 0usize;
    let mut background_index = 0usize;
    for shaped_line in &line.lines {
        let mut items = Vec::with_capacity(shaped_line.items.len());
        for item in &shaped_line.items {
            match item {
                crate::text::ShapedTextItem::GlyphRun(run) => {
                    items.push(LayoutItem::GlyphRun(LayoutGlyphRun {
                        text_range: run.text_range.clone(),
                        font: font.clone(),
                        font_size,
                        variation_coords: Vec::new(),
                        synthesis: fontique::Synthesis::default(),
                        glyphs: run
                            .quads
                            .iter()
                            .map(|quad| LayoutGlyph {
                                id: 0,
                                x: quad.position().x,
                                y: quad.position().y,
                            })
                            .collect(),
                    }));
                }
                crate::text::ShapedTextItem::InlineBox(inline) => {
                    items.push(LayoutItem::InlineBox(*inline));
                }
            }
        }
        let mut decorations = Vec::with_capacity(shaped_line.decorations.len());
        for quad in &shaped_line.decorations {
            decorations.push(LayoutDecoration {
                rect: quad.rect,
                kind: crate::text::TextDecorationKind::Underline,
                source: StyleSource::Run(u16::try_from(deco_index).unwrap_or(u16::MAX)),
            });
            deco_index += 1;
        }
        let mut backgrounds = Vec::with_capacity(shaped_line.backgrounds.len());
        for quad in &shaped_line.backgrounds {
            backgrounds.push(LayoutSpan {
                left: quad.rect.origin.x,
                right: quad.rect.origin.x + quad.rect.size.width,
                source: StyleSource::Run(
                    u16::try_from(deco_total + background_index).unwrap_or(u16::MAX),
                ),
            });
            background_index += 1;
        }
        lines.push(LayoutLine {
            text_range: shaped_line.text_range.clone(),
            baseline: shaped_line.baseline,
            offset: LogicalPx::ZERO,
            line_top: shaped_line.line_top,
            line_height: shaped_line.line_height,
            advance: shaped_line.advance,
            items,
            decorations,
            backgrounds,
            clipped: false,
        });
    }
    GlyphLayout {
        text: line.text.clone(),
        lines,
        width: line.width,
        height: line.height,
        first_baseline: line.first_baseline,
        font_stack_version: line.font_stack_version,
        diagnostics: Vec::new(),
        shaped,
    }
}

#[cfg(test)]
fn test_explicit_style(
    content: &TextContent,
    line: &crate::text::ShapedLine,
) -> std::sync::Arc<crate::text::ResolvedTextStyle> {
    let base = crate::text::ResolvedTextStyle::resolve(&content.style);
    let mut runs: Vec<crate::text::ResolvedTextRun> = Vec::new();
    for shaped_line in &line.lines {
        for quad in &shaped_line.decorations {
            let mut style = base.clone();
            style.runs = Box::new([]);
            style.extras.get_or_insert_with(Box::default).decorations =
                crate::text::TextDecorations {
                    underline: Some(crate::text::TextDecoration {
                        color: Some(quad.color),
                        thickness: quad.rect.size.height,
                    }),
                    strikethrough: None,
                };
            runs.push(crate::text::ResolvedTextRun { range: 0..0, style });
        }
    }
    for shaped_line in &line.lines {
        for quad in &shaped_line.backgrounds {
            let mut style = base.clone();
            style.runs = Box::new([]);
            style.extras.get_or_insert_with(Box::default).background =
                Some(crate::text::TextBackground {
                    color: quad.color,
                    corner_radius: quad.corner_radius,
                    padding_x: LogicalPx::ZERO,
                });
            runs.push(crate::text::ResolvedTextRun { range: 0..0, style });
        }
    }
    let mut style = base;
    style.runs = runs.into_boxed_slice();
    std::sync::Arc::new(style)
}

#[cfg(test)]
fn test_runs(line: &crate::text::ShapedLine) -> SmallVec<[crate::text::RunHeader; 1]> {
    let mut runs = SmallVec::new();
    for shaped_line in &line.lines {
        for item in &shaped_line.items {
            if let crate::text::ShapedTextItem::GlyphRun(run) = item {
                runs.push(crate::text::RunHeader::new(
                    Some(run.color),
                    std::sync::Arc::clone(&run.quads),
                ));
            }
        }
    }
    runs
}

#[cfg(test)]
fn test_block_from_line(
    text: smol_str::SmolStr,
    line: &crate::text::ShapedLine,
    width: LogicalPx,
    generation: u32,
    color_generation: u32,
) -> std::sync::Arc<crate::text::block::TextBlock> {
    use crate::{
        math::px,
        text::{
            ResolvedTextStyle, TextStylePatch,
            block::{BlockBuilder, ParagraphPaint, test_paragraph_layout_from_parts},
        },
    };
    let style: ResolvedTextStyle = TextStylePatch::new(px(16.0)).resolved();
    let shaped = std::sync::Arc::new(crate::text::shape::ShapedText::blank_for_text_test(
        text.clone(),
        style.clone(),
    ));
    let layout = std::sync::Arc::new(test_layout(std::sync::Arc::clone(&shaped), line));
    let fallback = line
        .lines
        .first()
        .map_or(px(20.0), |shaped_line| shaped_line.line_height);
    let paragraph = test_paragraph_layout_from_parts(layout, shaped, fallback);
    let mut builder = BlockBuilder::new(
        text.clone(),
        width,
        style.alignment,
        1,
        style.size * style.line_height.unwrap_or(1.0),
    );
    builder.push(
        paragraph,
        0..text.len(),
        Some(ParagraphPaint::new(
            test_runs(line),
            generation,
            color_generation,
        )),
    );
    builder.finish()
}

#[cfg(test)]
fn install_test_slot(
    tree: &mut NodeTree,
    node: NodeId,
    content: &TextContent,
    line: &crate::text::ShapedLine,
    width: LogicalPx,
    generation: u32,
) -> bool {
    let shaped = test_shaped_for(content);
    let layout_key = std::sync::Arc::new(crate::text::keys::LayoutKey::new(
        crate::text::keys::ShapeKey::new(content, 1),
        width,
        &crate::text::ResolvedTextStyle::resolve(&content.style),
    ));
    let block = test_block_from_line(
        content.text.clone(),
        line,
        width,
        generation,
        line.color_atlas_generation,
    );
    let editable = tree.editable(node).is_some();
    let measure_block = std::sync::Arc::clone(&block);
    if let Some(target) = tree.arena.get_mut(node) {
        target.set_measure(if editable {
            Box::new(move |known, available| measure_block.measure_editable(known, available))
        } else {
            Box::new(move |known, available| measure_block.measure(known, available))
        });
    }
    let _ = shaped;
    let index = node.index() as usize;
    if tree.text_slots.len() <= index {
        tree.text_slots.resize_with(index + 1, || None);
    }
    let fresh = TextSlot {
        block: Some(block),
        shaped: None,
        measure: None,
        layout_key,
        explicit_style: test_explicit_style(content, line),
        laid_width_bits: width.value().to_bits(),
        dpi_epoch: 1,
        generation,
        color_generation: line.color_atlas_generation,
        flags: 0,
    };
    tree.text_slots[index] = Some(fresh);
    tree.mark_paint(node);
    true
}

#[cfg(test)]
pub(crate) fn install_text_line_for_test(
    tree: &mut NodeTree,
    node: NodeId,
    content: &TextContent,
    line: std::rc::Rc<crate::text::ShapedLine>,
    width: LogicalPx,
) -> bool {
    install_test_slot(tree, node, content, &line, width, line.atlas_generation)
}

#[cfg(test)]
pub(crate) fn set_text_line(
    tree: &mut NodeTree,
    node: NodeId,
    line: std::rc::Rc<crate::text::ShapedLine>,
    width: LogicalPx,
) -> bool {
    let index = node.index() as usize;
    let Some(slot) = tree.text_slots.get_mut(index).and_then(Option::as_mut) else {
        return false;
    };
    let Some(block) = slot.block.as_ref() else {
        return false;
    };
    let text = block.text().into();
    let rebuilt = test_block_from_line(
        text,
        &line,
        width,
        line.atlas_generation,
        line.color_atlas_generation,
    );
    slot.block = Some(rebuilt);
    slot.laid_width_bits = width.value().to_bits();
    slot.generation = line.atlas_generation;
    slot.color_generation = line.color_atlas_generation;
    slot.flags = 0;
    tree.mark_paint(node);
    true
}

#[cfg(test)]
pub(crate) fn text_line(tree: &NodeTree, node: NodeId) -> Option<crate::text::ShapedLine> {
    use crate::text::shape::LayoutItem;
    let slot = tree.text_slot(node)?;
    if !slot.laid() {
        return None;
    }
    let block = slot.block.as_ref()?;
    if let Some((layout, runs)) = block.whole_painted() {
        let mut runs = runs.iter();
        let mut lines = Vec::with_capacity(layout.lines.len());
        for line in &layout.lines {
            let mut items = Vec::with_capacity(line.items.len());
            for item in &line.items {
                match item {
                    LayoutItem::GlyphRun(run) => {
                        let header = runs.next()?;
                        items.push(crate::text::ShapedTextItem::GlyphRun(
                            crate::text::ShapedGlyphRun::new(
                                header
                                    .color
                                    .or(slot.explicit_style().explicit_color)
                                    .unwrap_or(crate::paint::color::Color::BLACK),
                                run.text_range.clone(),
                                std::sync::Arc::clone(&header.quads),
                            ),
                        ));
                    }
                    LayoutItem::InlineBox(inline) => {
                        items.push(crate::text::ShapedTextItem::InlineBox(*inline));
                    }
                }
            }
            lines.push(crate::text::ShapedTextLine {
                text_range: line.text_range.clone(),
                baseline: line.baseline,
                line_top: line.line_top,
                line_height: line.line_height,
                advance: line.advance,
                items,
                decorations: line.decoration_quads(slot.explicit_style(), None),
                backgrounds: line.background_quads(slot.explicit_style()),
            });
        }
        return Some(crate::text::ShapedLine {
            text: block.text().into(),
            lines,
            width: layout.width,
            height: layout.height,
            first_baseline: layout.first_baseline,
            atlas_generation: slot.generation(),
            color_atlas_generation: slot.color_generation(),
            font_stack_version: layout.font_stack_version,
            scale: crate::math::DevicePixelRatio::ONE,
        });
    }
    let mut lines = Vec::with_capacity(block.line_count());
    for (index, paragraph) in block.paragraphs().iter().enumerate() {
        let local = block.layouts()[index].layout();
        if local.lines.is_empty() {
            let line_height = block.paragraph_height(index);
            let baseline = block.layouts()[index]
                .empty_metrics()
                .map_or(paragraph.top + line_height, |metrics| {
                    paragraph.top + metrics.first_baseline.unwrap_or(line_height)
                });
            lines.push(crate::text::ShapedTextLine {
                text_range: paragraph.text.start..paragraph.text.start,
                baseline,
                line_top: paragraph.top,
                line_height,
                advance: crate::math::LogicalPx::ZERO,
                items: Vec::new(),
                decorations: Vec::new(),
                backgrounds: Vec::new(),
            });
            continue;
        }
        let mut runs = block
            .paint(index)
            .map(|paint| paint.runs.iter())
            .into_iter()
            .flatten();
        for line in &local.lines {
            let mut items = Vec::with_capacity(line.items.len());
            for item in &line.items {
                match item {
                    LayoutItem::GlyphRun(run) => {
                        let header = runs.next()?;
                        let quads: Vec<crate::paint::primitive::GlyphQuad> = header
                            .quads
                            .iter()
                            .map(|quad| crate::paint::primitive::GlyphQuad {
                                y: quad.y + paragraph.top.value(),
                                ..*quad
                            })
                            .collect();
                        items.push(crate::text::ShapedTextItem::GlyphRun(
                            crate::text::ShapedGlyphRun::new(
                                header
                                    .color
                                    .or(slot.explicit_style().explicit_color)
                                    .unwrap_or(crate::paint::color::Color::BLACK),
                                run.text_range.start + paragraph.text.start
                                    ..run.text_range.end + paragraph.text.start,
                                quads.into(),
                            ),
                        ));
                    }
                    LayoutItem::InlineBox(inline) => {
                        items.push(crate::text::ShapedTextItem::InlineBox(
                            crate::text::ShapedInlineBox {
                                rect: inline.rect.translate(crate::math::LogicalPoint::new(
                                    crate::math::LogicalPx::ZERO,
                                    paragraph.top,
                                )),
                                ..*inline
                            },
                        ));
                    }
                }
            }
            let line_top = line.line_top + paragraph.top;
            let baseline = line.baseline + paragraph.top;
            let offset =
                crate::math::LogicalPoint::new(crate::math::LogicalPx::ZERO, paragraph.top);
            let decorations = line
                .decoration_quads(slot.explicit_style(), None)
                .into_iter()
                .map(|quad| crate::text::ShapedQuad {
                    rect: quad.rect.translate(offset),
                    ..quad
                })
                .collect();
            let backgrounds = line
                .background_quads(slot.explicit_style())
                .into_iter()
                .map(|quad| crate::text::ShapedQuad {
                    rect: quad.rect.translate(offset),
                    ..quad
                })
                .collect();
            lines.push(crate::text::ShapedTextLine {
                text_range: line.text_range.start + paragraph.text.start
                    ..line.text_range.end + paragraph.text.start,
                baseline,
                line_top,
                line_height: line.line_height,
                advance: line.advance,
                items,
                decorations,
                backgrounds,
            });
        }
    }
    Some(crate::text::ShapedLine {
        text: block.text().into(),
        lines,
        width: block.width(),
        height: block.height(),
        first_baseline: block.first_baseline(),
        atlas_generation: slot.generation(),
        color_atlas_generation: slot.color_generation(),
        font_stack_version: block.font_stack_version(),
        scale: crate::math::DevicePixelRatio::ONE,
    })
}

pub(crate) fn text_content_width(tree: &NodeTree, node: NodeId) -> LogicalPx {
    tree.arena
        .get(node)
        .map_or(LogicalPx::ZERO, |target| target.text_content_width())
}

pub(crate) fn refresh_text_style(
    tree: &mut NodeTree,
    node: NodeId,
    explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
) -> bool {
    let Some(slot) = tree.text_slot(node) else {
        return false;
    };
    let recolored = slot
        .block
        .as_ref()
        .map(|block| block.recolor_runs(&explicit_style));
    let Some(slot) = tree.text_slot_mut(node) else {
        return false;
    };
    slot.explicit_style = explicit_style;
    if let Some(block) = recolored {
        slot.block = Some(block);
    }
    tree.mark_paint(node);
    true
}

#[cfg(test)]
pub(crate) fn text_measured_size(tree: &NodeTree, node: NodeId) -> Option<LogicalSize> {
    tree.arena
        .get(node)
        .map(|target| target.text_measured_size())
}

pub(crate) fn text_slot(tree: &NodeTree, node: NodeId) -> Option<&TextSlot> {
    tree.text_slots
        .get(node.index() as usize)
        .and_then(Option::as_ref)
}

pub(crate) fn text_slot_mut(tree: &mut NodeTree, node: NodeId) -> Option<&mut TextSlot> {
    tree.text_slots
        .get_mut(node.index() as usize)
        .and_then(Option::as_mut)
}

fn text_laid_block<'a>(
    tree: &'a NodeTree,
    node: NodeId,
    content: &TextContent,
) -> Result<
    (
        &'a TextSlot,
        &'a std::sync::Arc<crate::text::block::TextBlock>,
    ),
    EngineError,
> {
    let slot = tree.text_slot(node).ok_or_else(|| EngineError::TextShape {
        node,
        detail: SmolStr::new_static("text has not been shaped yet"),
    })?;
    let block = slot.block.as_ref().ok_or_else(|| EngineError::TextShape {
        node,
        detail: SmolStr::new_static("text has not been laid out yet"),
    })?;
    if tree.text_dirty_pending(node) || block.text() != content.text.as_str() {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static(
                "text content/style changed since the last shape; wait for the text pass",
            ),
        });
    }
    let expected_width =
        expected_layout_width(tree, node).ok_or_else(|| EngineError::TextShape {
            node,
            detail: SmolStr::new_static("text has not been laid out yet"),
        })?;
    if slot.laid_width_bits() != expected_width.value().to_bits() {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static(
                "text layout width changed since the last text pass; wait for the text pass",
            ),
        });
    }
    Ok((slot, block))
}

pub(crate) fn text_selection_rects(
    tree: &NodeTree,
    node: NodeId,
    anchor: usize,
    focus: usize,
) -> Result<Vec<LogicalRect>, EngineError> {
    let Some(target) = tree.arena.get(node) else {
        return Err(EngineError::StaleNode { node });
    };
    if !target.kind_tag().is_text() {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static("node is not a text node"),
        });
    }
    let Some(content) = tree.text_content(node) else {
        return Err(EngineError::StaleNode { node });
    };
    let (_, block) = text_laid_block(tree, node, content)?;
    Ok(block.selection_rects(anchor, focus))
}

pub(crate) fn text_caret_rect(
    tree: &NodeTree,
    node: NodeId,
    byte_index: usize,
) -> Result<LogicalRect, EngineError> {
    let Some(target) = tree.arena.get(node) else {
        return Err(EngineError::StaleNode { node });
    };
    if !target.kind_tag().is_text() {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static("node is not a text node"),
        });
    }
    let Some(content) = tree.text_content(node) else {
        return Err(EngineError::StaleNode { node });
    };
    let (slot, block) = text_laid_block(tree, node, content)?;
    let text = content.text.as_str();
    if byte_index > text.len() {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static("byte index is past the end of the text"),
        });
    }
    if !text.is_char_boundary(byte_index) {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static("byte index is not a char boundary"),
        });
    }

    let mut rect = block.caret_rect(byte_index);
    if rect.size.width <= LogicalPx::ZERO {
        rect.size.width = px(1.0);
    }
    if rect.size.height <= LogicalPx::ZERO {
        let style_size = slot.explicit_style().size.max(px(1.0));
        let line_height = slot.explicit_style().line_height.unwrap_or(1.0).max(0.0);
        rect.size.height = (style_size * line_height).max(px(1.0));
    }
    Ok(rect)
}

pub(crate) fn expected_layout_width(tree: &NodeTree, node: NodeId) -> Option<LogicalPx> {
    let slot = tree.text_slot(node)?;
    let block = slot.block.as_ref()?;
    let width = tree.text_content_width(node);
    if width > LogicalPx::ZERO {
        Some(width)
    } else {
        Some(block.max_content_width())
    }
}

pub(crate) fn laid_width(tree: &NodeTree, node: NodeId) -> Option<LogicalPx> {
    let slot = tree.text_slot(node)?;
    let _block = slot.block.as_ref()?;
    let width = expected_layout_width(tree, node)?;
    (slot.laid_width_bits() == width.value().to_bits()).then_some(width)
}

pub(crate) fn text_byte_index_at(
    tree: &NodeTree,
    node: NodeId,
    local_point: LogicalPoint,
) -> Result<usize, EngineError> {
    let Some(target) = tree.arena.get(node) else {
        return Err(EngineError::StaleNode { node });
    };
    if !target.kind_tag().is_text() {
        return Err(EngineError::StaleNode { node });
    }
    let Some(content) = tree.text_content(node) else {
        return Err(EngineError::StaleNode { node });
    };
    let (slot, block) =
        text_laid_block(tree, node, content).map_err(|_| EngineError::StaleNode { node })?;
    if !slot.laid() {
        return Err(EngineError::StaleNode { node });
    }
    Ok(block.byte_index_at(local_point))
}

#[cfg(test)]
pub(crate) fn text_paragraphs(
    tree: &NodeTree,
    node: NodeId,
) -> Option<&[std::sync::Arc<crate::text::block::ParagraphLayout>]> {
    Some(tree.text_block(node)?.layouts())
}

pub(crate) fn note_text_edit_range(
    tree: &mut NodeTree,
    node: NodeId,
    range: core::ops::Range<usize>,
) {
    tree.text_edit_ranges.insert(node, range);
}

pub(crate) fn take_text_edit_range(
    tree: &mut NodeTree,
    node: NodeId,
) -> Option<core::ops::Range<usize>> {
    tree.text_edit_ranges.remove(&node)
}

#[cfg(test)]
#[must_use]
pub(crate) fn text_edit_range(tree: &NodeTree, node: NodeId) -> Option<&core::ops::Range<usize>> {
    tree.text_edit_ranges.get(&node)
}

pub(crate) fn text_block(
    tree: &NodeTree,
    node: NodeId,
) -> Option<&std::sync::Arc<crate::text::block::TextBlock>> {
    tree.text_slot(node)?.block()
}

pub(crate) fn set_text_block(
    tree: &mut NodeTree,
    node: NodeId,
    block: std::sync::Arc<crate::text::block::TextBlock>,
) -> bool {
    let Some(slot) = tree.text_slot_mut(node) else {
        return false;
    };
    slot.block = Some(block);
    true
}

pub(crate) fn text_paragraph_at_byte(tree: &NodeTree, node: NodeId, byte: usize) -> Option<usize> {
    text_block(tree, node)?.paragraph_at_byte(byte)
}

pub(crate) fn text_paragraph_bytes(
    tree: &NodeTree,
    node: NodeId,
    index: usize,
) -> Option<core::ops::Range<usize>> {
    text_block(tree, node)?.paragraph_bytes(index)
}

pub(crate) fn text_paragraphs_for_edit(
    tree: &NodeTree,
    node: NodeId,
    range: core::ops::Range<usize>,
) -> Option<core::ops::Range<usize>> {
    Some(text_block(tree, node)?.paragraph_for_edit(range))
}

pub(crate) fn invalidate_text_line(tree: &mut NodeTree, node: NodeId) -> bool {
    let index = node.index() as usize;
    let Some(slot) = tree.text_slots.get_mut(index).and_then(Option::as_mut) else {
        return false;
    };

    slot.laid_width_bits = 0;
    slot.generation = 0;
    slot.color_generation = 0;
    if let Some(editable) = tree.editable_slots.get_mut(index).and_then(Option::as_mut) {
        editable.clear_placeholder_line();
    }
    tree.mark_text_layout_dirty(node);
    tree.mark_paint(node);
    true
}

pub(crate) fn invalidate_text_layout(tree: &mut NodeTree, node: NodeId) -> bool {
    if tree.invalidate_measure(node).is_err() {
        return false;
    }
    tree.mark_paint(node)
}

pub(crate) fn mark_all_text_dirty(tree: &mut NodeTree) {
    let nodes: Vec<NodeId> = tree.text_nodes().to_vec();
    for node in nodes {
        tree.mark_text_dirty(node);
        tree.mark_text_layout_dirty(node);
    }
}

pub(crate) fn take_bind_text(
    tree: &mut NodeTree,
    node: NodeId,
) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>> {
    tree.arena.get_mut(node)?.take_text_bind()
}

pub(crate) fn put_bind_text(
    tree: &mut NodeTree,
    node: NodeId,
    bind_text: Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>,
) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => {
            target.set_text_bind(bind_text);
            true
        }
        None => false,
    }
}

pub(crate) fn take_geometry_damage_escalation(tree: &mut NodeTree) -> bool {
    std::mem::take(&mut tree.geometry_damage_escalation)
}

pub(crate) fn geometry_transform(tree: &NodeTree, node: NodeId) -> Transform {
    tree.geometry_transforms
        .get(&node)
        .copied()
        .unwrap_or(Transform::IDENTITY)
}

pub(crate) fn has_geometry_transforms(tree: &NodeTree) -> bool {
    !tree.geometry_transforms.is_empty()
}

pub(crate) fn set_geometry_transform(
    tree: &mut NodeTree,
    node: NodeId,
    transform: Transform,
    extra_damage: LogicalRect,
) -> Result<(), EngineError> {
    match tree.arena.get(node).map(|target| target.kind()) {
        Some(NodeKind::Geometry(_)) => {}
        _ => return Err(EngineError::StaleNode { node }),
    }
    if transform == Transform::IDENTITY {
        tree.geometry_transforms.remove(&node);
    } else {
        tree.geometry_transforms.insert(node, transform);
    }
    tree.mark_paint(node);
    if let Some(target) = tree.arena.get_mut(node) {
        target.set_damage(target.damage().union(extra_damage));
    }
    Ok(())
}

pub(crate) fn content_offset(tree: &NodeTree, node: NodeId) -> LogicalPoint {
    tree.arena
        .get(node)
        .map_or(LogicalPoint::ZERO, |target| target.content_offset())
}

pub(crate) fn chunk_of(tree: &NodeTree, node: NodeId) -> Option<ChunkId> {
    tree.render_slots
        .get(node.index() as usize)
        .map(|slot| slot.chunk_head)
        .filter(|id| !id.is_none())
}

pub(crate) fn chunk_count(tree: &NodeTree, node: NodeId) -> usize {
    tree.render_slots
        .get(node.index() as usize)
        .map_or(0, |slot| usize::from(slot.own_chunks))
}

pub(crate) fn chunk_at(tree: &NodeTree, node: NodeId, index: usize) -> Option<ChunkId> {
    let slot = tree.render_slots.get(node.index() as usize)?;
    tree.chunks.chain(slot.chunk_head).nth(index)
}

pub(crate) const ORDER_SPLICE_LIMIT: usize = 16;

fn saturating_delta(value: u32, delta: i64) -> u32 {
    if delta >= 0 {
        value.saturating_add(u32::try_from(delta).unwrap_or(u32::MAX))
    } else {
        value.saturating_sub(u32::try_from(-delta).unwrap_or(u32::MAX))
    }
}

fn slot_order_pos(tree: &NodeTree, slot: NodeSlot) -> u32 {
    tree.render_slots
        .get(slot.index() as usize)
        .map_or(0, |render| render.order_pos)
}

fn slot_own_chunks(tree: &NodeTree, slot: NodeSlot) -> u32 {
    tree.render_slots
        .get(slot.index() as usize)
        .map_or(0, |render| u32::from(render.own_chunks))
}

fn slot_subtree_chunks(tree: &NodeTree, slot: NodeSlot) -> u32 {
    tree.render_slots
        .get(slot.index() as usize)
        .map_or(0, |render| render.subtree_chunks)
}

pub(crate) fn order_anchor(tree: &NodeTree, parent: NodeId, index: usize) -> u32 {
    if index == 0 {
        let slot = NodeSlot::from(parent);
        return slot_order_pos(tree, slot) + slot_own_chunks(tree, slot);
    }
    let Some(previous) = tree.child_at(parent, index - 1) else {
        let slot = NodeSlot::from(parent);
        return slot_order_pos(tree, slot) + slot_subtree_chunks(tree, slot);
    };
    let slot = NodeSlot::from(previous);
    slot_order_pos(tree, slot) + slot_subtree_chunks(tree, slot)
}

fn order_shift_subtree(tree: &mut NodeTree, slot: NodeSlot, delta: i64) {
    let mut stack: SmallVec<[NodeSlot; 16]> = SmallVec::new();
    stack.push(slot);
    while let Some(current) = stack.pop() {
        if let Some(render) = tree.render_slots.get_mut(current.index() as usize) {
            render.order_pos = saturating_delta(render.order_pos, delta);
        }
        for child in tree.children_slot(current) {
            stack.push(*child);
        }
    }
}

fn order_shift_following(tree: &mut NodeTree, slot: NodeSlot, delta: i64) {
    let count = tree.child_count_slot(slot);
    for index in 0..count {
        let child = tree.children_slot(slot)[index];
        order_shift_subtree(tree, child, delta);
    }
    let mut cursor = slot;
    while let Some(parent) = tree.parent_slot(tree.id_of_slot(cursor)) {
        let Some(position) = tree
            .children_slot(parent)
            .iter()
            .position(|child| *child == cursor)
        else {
            break;
        };
        let count = tree.child_count_slot(parent);
        for index in position + 1..count {
            let child = tree.children_slot(parent)[index];
            order_shift_subtree(tree, child, delta);
        }
        cursor = parent;
    }
}

fn order_shift_after_child(tree: &mut NodeTree, parent: NodeId, from: usize, delta: i64) {
    let slot = NodeSlot::from(parent);
    let count = tree.child_count_slot(slot);
    for index in from..count {
        let child = tree.children_slot(slot)[index];
        order_shift_subtree(tree, child, delta);
    }
    let mut cursor = slot;
    while let Some(grandparent) = tree.parent_slot(tree.id_of_slot(cursor)) {
        let Some(position) = tree
            .children_slot(grandparent)
            .iter()
            .position(|child| *child == cursor)
        else {
            break;
        };
        let count = tree.child_count_slot(grandparent);
        for index in position + 1..count {
            let child = tree.children_slot(grandparent)[index];
            order_shift_subtree(tree, child, delta);
        }
        cursor = grandparent;
    }
}

fn order_assign_positions(tree: &mut NodeTree, slot: NodeSlot, cursor: &mut u32) {
    let own = slot_own_chunks(tree, slot);
    if let Some(render) = tree.render_slots.get_mut(slot.index() as usize) {
        render.order_pos = *cursor;
    }
    *cursor = cursor.saturating_add(own);
    let count = tree.child_count_slot(slot);
    for index in 0..count {
        let child = tree.children_slot(slot)[index];
        order_assign_positions(tree, child, cursor);
    }
}

#[cfg(test)]
pub(crate) fn order_matches_tree(tree: &NodeTree) -> bool {
    fn walk(
        tree: &NodeTree,
        slot: NodeSlot,
        cursor: &mut u32,
        expected: &mut Vec<ChunkId>,
    ) -> bool {
        let own = slot_own_chunks(tree, slot);
        if slot_order_pos(tree, slot) != *cursor {
            return false;
        }
        let head = tree
            .render_slots
            .get(slot.index() as usize)
            .map_or(ChunkId::NONE, |render| render.chunk_head);
        let mut collected = 0u32;
        for id in tree.chunks.chain(head) {
            expected.push(id);
            collected += 1;
        }
        if collected != own {
            return false;
        }
        *cursor = cursor.saturating_add(own);
        let mut subtree = own;
        let count = tree.child_count_slot(slot);
        for index in 0..count {
            let child = tree.children_slot(slot)[index];
            if !walk(tree, child, cursor, expected) {
                return false;
            }
            subtree = subtree.saturating_add(slot_subtree_chunks(tree, child));
        }
        slot_subtree_chunks(tree, slot) == subtree
    }
    let mut expected = Vec::new();
    let mut cursor = 0u32;
    walk(tree, tree.root_slot(), &mut cursor, &mut expected)
        && tree.chunks.order() == expected.as_slice()
}

fn order_insert_own(tree: &mut NodeTree, node: NodeId, chunks: &[ChunkId]) {
    if !tree.order_tracking() {
        return;
    }
    let slot = NodeSlot::from(node);
    let at = slot_order_pos(tree, slot) as usize + slot_own_chunks(tree, slot) as usize;
    tree.chunks.splice_insert(at, chunks);
    order_shift_following(tree, slot, chunks.len() as i64);
    tree.note_order_emission_splice();
}

fn order_remove_own(tree: &mut NodeTree, node: NodeId, own_index: usize, count: usize) {
    if !tree.order_tracking() || count == 0 {
        return;
    }
    let slot = NodeSlot::from(node);
    let at = slot_order_pos(tree, slot) as usize + own_index;
    tree.chunks.splice_remove(at, count);
    order_shift_following(tree, slot, -(count as i64));
    tree.note_order_emission_splice();
}

pub(crate) fn order_initialize_new_node(
    tree: &mut NodeTree,
    node: NodeId,
    parent: NodeId,
    index: usize,
) {
    if !tree.order_tracking() {
        tree.request_order_fallback();
        return;
    }
    let at = order_anchor(tree, parent, index);
    if let Some(render) = tree.render_slots.get_mut(node.index() as usize) {
        render.order_pos = at;
    }
}

pub(crate) fn order_insert_subtree(
    tree: &mut NodeTree,
    node: NodeId,
    parent: NodeId,
    index: usize,
    chunks: &[ChunkId],
) {
    if !tree.order_tracking() {
        tree.request_order_fallback();
        return;
    }
    let at = order_anchor(tree, parent, index);
    tree.chunks.splice_insert(at as usize, chunks);
    let mut cursor = at;
    order_assign_positions(tree, NodeSlot::from(node), &mut cursor);
    order_shift_after_child(tree, parent, index + 1, chunks.len() as i64);
    tree.note_order_splice();
}

pub(crate) fn order_remove_subtree(
    tree: &mut NodeTree,
    node: NodeId,
    parent: NodeId,
    index: usize,
) {
    if !tree.order_tracking() {
        tree.request_order_fallback();
        return;
    }
    let slot = NodeSlot::from(node);
    let count = slot_subtree_chunks(tree, slot);
    if count == 0 {
        return;
    }
    let at = slot_order_pos(tree, slot) as usize;
    tree.chunks.splice_remove(at, count as usize);
    order_shift_after_child(tree, parent, index + 1, -(count as i64));
    tree.note_order_splice();
}

pub(crate) fn order_subtree_chunks(tree: &NodeTree, node: NodeId) -> SmallVec<[ChunkId; 8]> {
    let mut chunks = SmallVec::new();
    let mut stack: SmallVec<[NodeSlot; 16]> = SmallVec::new();
    stack.push(NodeSlot::from(node));
    while let Some(current) = stack.pop() {
        let head = tree
            .render_slots
            .get(current.index() as usize)
            .map_or(ChunkId::NONE, |render| render.chunk_head);
        chunks.extend(tree.chunks.chain(head));
        for child in tree.children_slot(current).iter().rev() {
            stack.push(*child);
        }
    }
    chunks
}

pub(crate) fn order_rebuild_subtree(tree: &mut NodeTree, node: NodeId) {
    if !tree.order_tracking() {
        tree.request_order_fallback();
        return;
    }
    let slot = NodeSlot::from(node);
    let count = slot_subtree_chunks(tree, slot);
    if count == 0 {
        return;
    }
    let at = slot_order_pos(tree, slot) as usize;
    let mut chunks: SmallVec<[ChunkId; 8]> = SmallVec::new();
    fn walk(
        tree: &mut NodeTree,
        slot: NodeSlot,
        cursor: &mut u32,
        chunks: &mut SmallVec<[ChunkId; 8]>,
    ) {
        let own = slot_own_chunks(tree, slot);
        let head = tree
            .render_slots
            .get(slot.index() as usize)
            .map_or(ChunkId::NONE, |render| render.chunk_head);
        if let Some(render) = tree.render_slots.get_mut(slot.index() as usize) {
            render.order_pos = *cursor;
        }
        chunks.extend(tree.chunks.chain(head));
        *cursor = cursor.saturating_add(own);
        let count = tree.child_count_slot(slot);
        for index in 0..count {
            let child = tree.children_slot(slot)[index];
            walk(tree, child, cursor, chunks);
        }
    }
    let mut cursor = at as u32;
    walk(tree, slot, &mut cursor, &mut chunks);
    tree.chunks.splice_remove(at, count as usize);
    tree.chunks.splice_insert(at, &chunks);
    tree.note_order_splice();
}

pub(crate) fn set_chunk_head(tree: &mut NodeTree, node: NodeId, head: ChunkId) {
    let index = node.index() as usize;
    let Some(slot) = tree.render_slots.get(index) else {
        return;
    };
    let previous = slot.own_chunks;
    if head.is_none() {
        if let Some(slot) = tree.render_slots.get_mut(index) {
            slot.chunk_head = ChunkId::NONE;
            slot.own_chunks = 0;
        }
        order_remove_own(tree, node, 0, usize::from(previous));
        adjust_subtree_chunks(tree, node, -i64::from(previous));
        return;
    }
    if slot.chunk_head.is_none() {
        order_insert_own(tree, node, &[head]);
        if let Some(slot) = tree.render_slots.get_mut(index) {
            slot.chunk_head = head;
            slot.own_chunks = 1;
        }
        adjust_subtree_chunks(tree, node, 1);
        return;
    }
    if let Some(slot) = tree.render_slots.get_mut(index) {
        slot.chunk_head = head;
    }
}

pub(crate) fn append_chunk(tree: &mut NodeTree, node: NodeId, id: ChunkId) {
    let index = node.index() as usize;
    let Some(slot) = tree.render_slots.get(index) else {
        return;
    };
    let head = slot.chunk_head;
    let own = slot.own_chunks;
    if head.is_none() {
        set_chunk_head(tree, node, id);
        return;
    }
    let tail = tree.chunks.chain(head).last().unwrap_or(head);
    if !tree.chunks.set_next(tail, id) {
        return;
    }
    order_insert_own(tree, node, &[id]);
    if let Some(slot) = tree.render_slots.get_mut(index) {
        slot.own_chunks = own.saturating_add(1);
    }
    adjust_subtree_chunks(tree, node, 1);
}

pub(crate) fn detach_chunk(tree: &mut NodeTree, node: NodeId, id: ChunkId) -> bool {
    let index = node.index() as usize;
    let Some(slot) = tree.render_slots.get(index) else {
        return false;
    };
    let head = slot.chunk_head;
    if head == id {
        let next = tree
            .chunks
            .get(id)
            .map_or(ChunkId::NONE, |chunk| chunk.next);
        order_remove_own(tree, node, 0, 1);
        if let Some(slot) = tree.render_slots.get_mut(index) {
            slot.chunk_head = next;
            slot.own_chunks = slot.own_chunks.saturating_sub(1);
        }
        adjust_subtree_chunks(tree, node, -1);
        return true;
    }
    let mut position = 0usize;
    let mut cursor = head;
    while !cursor.is_none() {
        let Some(chunk) = tree.chunks.get(cursor) else {
            return false;
        };
        if chunk.next == id {
            let next = tree
                .chunks
                .get(id)
                .map_or(ChunkId::NONE, |chunk| chunk.next);
            let _ = tree.chunks.set_next(cursor, next);
            order_remove_own(tree, node, position + 1, 1);
            if let Some(slot) = tree.render_slots.get_mut(index) {
                slot.own_chunks = slot.own_chunks.saturating_sub(1);
            }
            adjust_subtree_chunks(tree, node, -1);
            return true;
        }
        position += 1;
        cursor = chunk.next;
    }
    false
}

pub(crate) fn clear_render_slot(tree: &mut NodeTree, node: NodeId) {
    let index = node.index() as usize;
    let Some(slot) = tree.render_slots.get(index) else {
        return;
    };
    let previous = slot.own_chunks;
    if let Some(slot) = tree.render_slots.get_mut(index) {
        slot.chunk_head = ChunkId::NONE;
        slot.own_chunks = 0;
        slot.bounds_local = LogicalRect::default();
    }
    if previous > 0 {
        order_remove_own(tree, node, 0, usize::from(previous));
        adjust_subtree_chunks(tree, node, -i64::from(previous));
    }
}

pub(crate) fn release_node_chunks(tree: &mut NodeTree, node: NodeId) -> usize {
    let index = node.index() as usize;
    let Some(slot) = tree.render_slots.get(index) else {
        return 0;
    };
    let head = slot.chunk_head;
    let ids: SmallVec<[ChunkId; 2]> = tree.chunks.chain(head).collect();
    for id in ids.iter().copied() {
        let translate = tree.chunks.chunk_translate(id);
        if translate != crate::paint::scene::CHUNK_TRANSLATE_NONE {
            tree.chains.release_translate_at(translate);
        }
        tree.chunks.release_chunk(id);
        tree.removed_chunks.push(id);
    }
    if let Some(slot) = tree.render_slots.get_mut(index) {
        slot.chunk_head = ChunkId::NONE;
        slot.own_chunks = 0;
        slot.bounds_local = LogicalRect::default();
    }
    if let Some(origin) = tree.chunk_origins.get_mut(index) {
        *origin = None;
    }
    ids.len()
}

pub(crate) fn adjust_subtree_chunks(tree: &mut NodeTree, node: NodeId, delta: i64) {
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        if let Some(slot) = tree.render_slots.get_mut(current.index() as usize) {
            slot.subtree_chunks = saturating_delta(slot.subtree_chunks, delta);
        }
        cursor = tree.parent(current);
    }
}

pub(crate) fn rebuild_render_order(tree: &mut NodeTree) -> Vec<ChunkId> {
    let mut order = Vec::new();
    rebuild_slot_order(tree, tree.root_slot(), &mut order);
    order
}

fn rebuild_slot_order(
    tree: &mut NodeTree,
    slot: crate::node::id::NodeSlot,
    order: &mut Vec<ChunkId>,
) -> u32 {
    let index = slot.index() as usize;
    let start = order.len() as u32;
    let head = tree
        .render_slots
        .get(index)
        .map_or(ChunkId::NONE, |render| render.chunk_head);
    let mut own = 0u32;
    for id in tree.chunks.chain(head) {
        order.push(id);
        own += 1;
    }
    let children: SmallVec<[crate::node::id::NodeSlot; 8]> =
        tree.children_slot(slot).iter().copied().collect();
    let mut subtree = own;
    for child in children {
        subtree = subtree.saturating_add(rebuild_slot_order(tree, child, order));
    }
    if let Some(render) = tree.render_slots.get_mut(index) {
        render.own_chunks = u16::try_from(own).unwrap_or(u16::MAX);
        render.subtree_chunks = subtree;
        render.order_pos = start;
    }
    subtree
}

pub(crate) fn baked_geometry_chunks(
    tree: &NodeTree,
    node: NodeId,
) -> Option<&SmallVec<[BakedGeometryChunk; 2]>> {
    tree.geometry_chunks.get(&node)
}

pub(crate) fn resize_baked_geometry_chunks(tree: &mut NodeTree, node: NodeId, len: usize) {
    if len == 0 {
        tree.geometry_chunks.remove(&node);
        return;
    }
    let entry = tree
        .geometry_chunks
        .entry(node)
        .or_insert_with(|| SmallVec::with_capacity(len));
    entry.resize(
        len,
        BakedGeometryChunk {
            revision: 0,
            bounds: LogicalRect::default(),
        },
    );
}

pub(crate) fn set_baked_geometry_chunk(
    tree: &mut NodeTree,
    node: NodeId,
    chunk: usize,
    baked: BakedGeometryChunk,
) {
    if let Some(entry) = tree.geometry_chunks.get_mut(&node)
        && let Some(slot) = entry.get_mut(chunk)
    {
        *slot = baked;
    }
}

pub(crate) fn mark_geometry_updated(tree: &mut NodeTree, geometry: GeometryId) -> usize {
    let Some(nodes) = tree.geometry_bindings.get(&geometry) else {
        return 0;
    };
    let nodes: SmallVec<[NodeId; 2]> = nodes.iter().copied().collect();
    let mut touched = 0;
    for node in nodes {
        let Some(target) = tree.arena.get(node) else {
            continue;
        };
        let is_canvas = target.kind_tag().is_canvas();
        if is_canvas {
            tree.mark_paint(node);
        } else {
            tree.mark_paint_keep_cache(node);
        }
        touched += 1;
    }
    touched
}

pub(crate) fn bind_geometry_node(tree: &mut NodeTree, geometry: GeometryId, node: NodeId) {
    let entry = tree.geometry_bindings.entry(geometry).or_default();
    if !entry.contains(&node) {
        entry.push(node);
    }
}

pub(crate) fn unbind_geometry_node(tree: &mut NodeTree, geometry: GeometryId, node: NodeId) {
    if let Some(nodes) = tree.geometry_bindings.get_mut(&geometry) {
        nodes.retain(|existing| *existing != node);
        if nodes.is_empty() {
            tree.geometry_bindings.remove(&geometry);
        }
    }
}

pub(crate) fn chunk_offset(tree: &NodeTree, node: NodeId) -> LogicalPoint {
    tree.arena
        .get(node)
        .map_or(LogicalPoint::ZERO, |target| target.chunk_offset())
}

pub(crate) fn set_chunk_offset(tree: &mut NodeTree, node: NodeId, offset: LogicalPoint) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.set_chunk_offset(offset);
    }
}

pub(crate) fn chunk_origin(tree: &NodeTree, node: NodeId) -> Option<LogicalPoint> {
    chunk_origin_at(tree, node.index() as usize)
}

pub(crate) fn chunk_origin_at(tree: &NodeTree, index: usize) -> Option<LogicalPoint> {
    tree.chunk_origins.get(index).copied().flatten()
}

pub(crate) fn set_chunk_origin(tree: &mut NodeTree, node: NodeId, origin: Option<LogicalPoint>) {
    let index = node.index() as usize;
    if tree.chunk_origins.len() <= index {
        tree.chunk_origins.resize_with(index + 1, || None);
    }
    tree.chunk_origins[index] = origin;
}

pub(crate) fn set_baked_screen_bounds(tree: &mut NodeTree, node: NodeId, bounds: LogicalRect) {
    let index = node.index() as usize;
    if tree.baked_screen_bounds.len() <= index {
        tree.baked_screen_bounds.resize_with(index + 1, || None);
    }
    tree.baked_screen_bounds[index] = Some(bounds);
}

pub(crate) fn painted_extent(tree: &NodeTree, node: NodeId) -> Option<PaintedExtent> {
    tree.painted_extents
        .get(node.index() as usize)
        .copied()
        .flatten()
}

pub(crate) fn set_painted_extent(tree: &mut NodeTree, node: NodeId, extent: Option<PaintedExtent>) {
    let index = node.index() as usize;
    if tree.painted_extents.len() <= index {
        tree.painted_extents.resize_with(index + 1, || None);
    }
    tree.painted_extents[index] = extent;
}

pub(crate) fn popup_transform(tree: &NodeTree, node: NodeId) -> Option<super::PopupTransform> {
    popup_transform_slot(tree, node.into())
}

pub(crate) fn popup_transform_slot(
    tree: &NodeTree,
    slot: NodeSlot,
) -> Option<super::PopupTransform> {
    tree.paint_traits_at(slot.index() as usize).popup()
}

pub(crate) fn set_popup_transform(
    tree: &mut NodeTree,
    node: NodeId,
    transform: Option<super::PopupTransform>,
) {
    let previous = tree.popup_transform(node);
    if previous == transform {
        return;
    }
    let index = node.index() as usize;
    tree.paint_traits_at_mut(index).set_popup(transform);
    let repaint = match (previous, transform) {
        (Some(previous), Some(next)) => {
            previous.offset != next.offset
                || previous.opacity != next.opacity
                || previous.scale != next.scale
                || previous.pivot != next.pivot
        }
        (None, None) => false,
        _ => true,
    };
    let opacity_only = matches!(
        (previous, transform),
        (Some(previous), Some(next))
            if previous.offset == next.offset
                && previous.scale == next.scale
                && previous.pivot == next.pivot
                && previous.opacity != next.opacity
    );
    if repaint {
        if opacity_only && try_mark_effect_fx(tree, node) {
            return;
        }
        let previous_opacity = previous.map_or(1.0, |transform| transform.opacity);
        let next_opacity = transform.map_or(1.0, |transform| transform.opacity);
        if previous_opacity != next_opacity {
            tree.note_effect_repaint();
        }
        #[cfg(feature = "test-support")]
        let composited =
            !tree.popup_scale_baking() && composite_popup_scale(tree, node, previous, transform);
        #[cfg(not(feature = "test-support"))]
        let composited = composite_popup_scale(tree, node, previous, transform);
        if composited {
            return;
        }
        let previous_offset = previous.map_or(LogicalPoint::ZERO, |transform| transform.offset);
        let next_offset = transform.map_or(LogicalPoint::ZERO, |transform| transform.offset);
        let delta = LogicalPoint::new(
            previous_offset.x - next_offset.x,
            previous_offset.y - next_offset.y,
        );
        tree.invalidate_context(node, delta);
    }
}

fn composite_popup_scale(
    tree: &mut NodeTree,
    node: NodeId,
    previous: Option<super::PopupTransform>,
    transform: Option<super::PopupTransform>,
) -> bool {
    let previous_offset = previous.map_or(LogicalPoint::ZERO, |transform| transform.offset);
    let next_offset = transform.map_or(LogicalPoint::ZERO, |transform| transform.offset);
    let previous_scale = previous.map_or(1.0, super::PopupTransform::paint_scale);
    let next_scale = transform.map_or(1.0, super::PopupTransform::paint_scale);
    let previous_opacity = previous.map_or(1.0, |transform| transform.opacity);
    let next_opacity = transform.map_or(1.0, |transform| transform.opacity);
    let eligible = tree.composite_eligible(node);
    let layer = tree.layer_scale(node);
    let active = eligible
        && ((next_scale != 1.0 && next_opacity > 0.0)
            || (layer.is_some() && previous_scale != 1.0 && next_scale == 1.0));
    if !active {
        return false;
    }
    let animated_scale = tree.animated_scale_at(node.index() as usize);
    if let Some(layer) = layer
        && previous_offset == next_offset
        && previous_opacity > 0.0
        && next_opacity > 0.0
        && animated_scale == crate::math::Vec2::ONE
    {
        let previous_pivot = previous.map_or(layer.pivot, |transform| transform.pivot);
        let next_pivot = transform.map_or(layer.pivot, |transform| transform.pivot);
        let translate = tree.animated_translate_at(node.index() as usize);
        let damage = layer
            .bounds
            .scaled_about(previous_pivot, crate::math::Vec2::splat(previous_scale))
            .union(
                layer
                    .bounds
                    .scaled_about(next_pivot, crate::math::Vec2::splat(next_scale)),
            )
            .translate(translate);
        tree.note_damage(node, damage);
        tree.mark_translate_change(node);
        return true;
    }
    if layer.is_some() {
        tree.force_full_paint();
        tree.mark_paint(node);
        return true;
    }
    tree.mark_subtree_paint(node);
    tree.request_layer_upgrade(node);
    true
}

pub(crate) fn popup_pointer_transparent(tree: &NodeTree, node: NodeId) -> bool {
    tree.popup_pointer_transparent
        .get(node.index() as usize)
        .copied()
        .unwrap_or(false)
}

pub(crate) fn set_popup_pointer_transparent(tree: &mut NodeTree, node: NodeId, transparent: bool) {
    let index = node.index() as usize;
    if tree.popup_pointer_transparent.len() <= index {
        tree.popup_pointer_transparent.resize(index + 1, false);
    }
    tree.popup_pointer_transparent[index] = transparent;
}

pub(crate) fn paint_state(
    tree: &NodeTree,
    slot: NodeSlot,
    animated_opacity: f32,
    screen_offset: LogicalPoint,
    bake_offset: LogicalPoint,
    inherited_opacity: f32,
    paint_scale: (f32, LogicalPoint),
) -> Option<super::PaintNodeState> {
    let index = slot.index() as usize;
    let target = tree.arena.get_at(slot.index())?;
    let origin = target.layout.bounds.origin;
    let externalized = tree.chunk_origin_at(index).is_some();
    let style = target.style();
    let patch = target.style_patch();
    let display_none = matches!(style.inner().display, taffy::style::Display::None);
    let visible = crate::style::computed::visible_declaration(patch);
    let needs_screen_bake = matches!(
        target.kind_tag(),
        super::NodeKindTag::Geometry | super::NodeKindTag::Canvas
    );
    let effective_bake = if needs_screen_bake {
        screen_offset
    } else {
        bake_offset
    };
    let current_screen_bounds = needs_screen_bake.then(|| {
        target
            .layout
            .bounds
            .translate(LogicalPoint::new(-screen_offset.x, -screen_offset.y))
    });
    let stored_screen_bounds = tree.baked_screen_bounds.get(index).copied().flatten();
    let style_alpha = match patch.opacity {
        Some(value) if value.is_nan() => 0.0,
        Some(value) => value.clamp(0.0, 1.0),
        None => 1.0,
    };
    let animated_alpha = animated_opacity;
    let opacity = inherited_opacity * style_alpha * animated_alpha;
    let alpha_local = (style_alpha * animated_alpha).clamp(0.0, 1.0);
    let reusable = target.paint_cache()
        && paint_scale_at(tree, index) == paint_scale
        && stored_screen_bounds == current_screen_bounds
        && (externalized || target.chunk_offset() == effective_bake);
    let clip = match style.clip {
        crate::paint::style::Clip::None => None,
        crate::paint::style::Clip::Bounds => Some((
            target
                .layout
                .bounds
                .translate(LogicalPoint::new(-screen_offset.x, -screen_offset.y))
                .inset(target.layout.border),
            [crate::math::LogicalPx::ZERO; 4],
        )),
        crate::paint::style::Clip::Rounded(radii) => Some((
            target
                .layout
                .bounds
                .translate(LogicalPoint::new(-screen_offset.x, -screen_offset.y))
                .inset(target.layout.border),
            radii,
        )),
    };
    let scroll = target
        .interaction()
        .and_then(|slot| slot.scroll)
        .map(|slot| slot.offset);
    let geometry = match target.kind() {
        NodeKind::Geometry(id) => Some(*id),
        _ => None,
    };
    Some(super::PaintNodeState {
        visible,
        display_none,
        reusable,
        chunk_head: chunk_of(tree, tree.id_of_slot(slot)),
        origin,
        geometry,
        children_range: target.children,
        clip,
        scroll,
        needs_screen_bake,
        opacity,
        alpha_local,
    })
}

pub(crate) fn local_alpha(tree: &NodeTree, node: NodeId) -> Option<f32> {
    let target = tree.arena.get(node)?;
    let style_alpha = match target.style_patch().opacity {
        Some(value) if value.is_nan() => 0.0,
        Some(value) => value.clamp(0.0, 1.0),
        None => 1.0,
    };
    let animated = tree.animated_opacity_at(node.index() as usize);
    let popup = tree
        .popup_transform(node)
        .map_or(1.0, |transform| transform.opacity.clamp(0.0, 1.0));
    Some(((style_alpha * animated).clamp(0.0, 1.0) * popup).clamp(0.0, 1.0))
}

pub(crate) fn try_mark_effect_fx(tree: &mut NodeTree, node: NodeId) -> bool {
    let chain = tree
        .render_slots
        .get(node.index() as usize)
        .map_or(crate::paint::scene::ChainId::NONE, |slot| slot.chain);
    let effect = tree.chains.chain_effect(chain);
    if effect.is_none() {
        return false;
    }
    let Some(current) = tree.chains.effect_node(effect).copied() else {
        return false;
    };
    if !current.layer_pass() || !current.palette_subtree() || current.alpha_local >= 1.0 {
        return false;
    }
    if current.alpha_local <= 0.0 {
        return false;
    }
    let layer_bounds = current.channel.is_layer() && !current.target.is_none();
    if !layer_bounds && current.content_bounds_local.is_empty() {
        return false;
    }
    let Some(next) = local_alpha(tree, node) else {
        return false;
    };
    if next >= 1.0 || next <= 0.0 {
        return false;
    }
    tree.chains_mut().set_effect_alpha(effect, next);
    dirty::mark_effect_fx(tree, node)
}

pub(crate) fn set_paint_scale(tree: &mut NodeTree, node: NodeId, scale: f32, pivot: LogicalPoint) {
    let index = node.index() as usize;
    if tree.paint_scales.len() <= index {
        tree.paint_scales
            .resize(index + 1, (1.0, LogicalPoint::ZERO));
    }
    tree.paint_scales[index] = (scale, pivot);
}

fn paint_scale_at(tree: &NodeTree, index: usize) -> (f32, LogicalPoint) {
    tree.paint_scales
        .get(index)
        .copied()
        .unwrap_or((1.0, LogicalPoint::ZERO))
}

pub(crate) fn set_reusable(tree: &mut NodeTree, node: NodeId) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.set_paint_cache(true);
    }
}

#[cfg(feature = "test-support")]
pub(crate) fn force_repaint_all(tree: &mut NodeTree) {
    tree.force_full_paint();
    let mut ids: Vec<NodeId> = Vec::new();
    tree.for_each_dfs(|id| ids.push(id));
    for id in ids {
        let _ = tree.mark_paint(id);
        if let Some(target) = tree.arena.get_mut(id) {
            target.set_paint_cache(false);
        }
    }
}

pub(crate) fn a11y_of(tree: &NodeTree, node: NodeId) -> Option<&crate::a11y::tree::NodeA11y> {
    tree.a11y_slots
        .get(node.index() as usize)
        .and_then(|slot| slot.as_deref())
}

pub(crate) fn take_bind_a11y(
    tree: &mut NodeTree,
    node: NodeId,
) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> crate::a11y::A11yPatch>> {
    tree.a11y_slots
        .get_mut(node.index() as usize)?
        .as_mut()?
        .bind
        .take()
}

pub(crate) fn put_bind_a11y(
    tree: &mut NodeTree,
    node: NodeId,
    bind: Box<dyn Fn(&mut ReadCtx<'_>) -> crate::a11y::A11yPatch>,
) -> bool {
    match tree
        .a11y_slots
        .get_mut(node.index() as usize)
        .and_then(|slot| slot.as_mut())
    {
        Some(slot) => {
            slot.bind = Some(bind);
            true
        }
        None => false,
    }
}

pub(crate) fn set_a11y_patch(
    tree: &mut NodeTree,
    node: NodeId,
    patch: crate::a11y::A11yPatch,
) -> bool {
    if tree.arena.get(node).is_none() {
        return false;
    }
    let index = node.index() as usize;
    if tree.a11y_slots.len() <= index {
        tree.a11y_slots.resize_with(index + 1, || None);
    }
    let slot = &mut tree.a11y_slots[index];
    let slot = slot.get_or_insert_with(|| Box::new(crate::a11y::tree::NodeA11y::new(None, None)));
    slot.patch = patch;
    true
}

pub(crate) fn take_bind_style(
    tree: &mut NodeTree,
    node: NodeId,
) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>> {
    tree.arena.get_mut(node)?.take_bind_style()
}

pub(crate) fn put_bind_style(
    tree: &mut NodeTree,
    node: NodeId,
    bind_style: Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>,
) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => {
            target.set_bind_style(bind_style);
            true
        }
        None => false,
    }
}

pub(crate) fn set_channel_deps(
    tree: &mut NodeTree,
    node: NodeId,
    channel: crate::node::dependency::BindChannel,
    deps: SmallVec<[SignalId; 8]>,
) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => target.set_channel_deps(channel, deps),
        None => return false,
    }
    true
}

pub(crate) fn set_style_patch(tree: &mut NodeTree, node: NodeId, patch: StylePatch) -> bool {
    let Some(target) = tree.arena.get(node) else {
        return false;
    };
    if *target.style_patch() == patch {
        return true;
    }
    let previous = target.style_patch().clone();
    let previous_override = super::style::SubtreeOverrideCounts::of(&previous);
    let previous_opacity = previous.opacity.map(f32::to_bits);
    let previous_visible = crate::style::computed::visible_declaration(&previous);
    let previous_enabled = crate::style::computed::enabled_declaration(&previous);
    let repaint = previous.background != patch.background
        || previous.border != patch.border
        || previous.focus_ring != patch.focus_ring;
    let value_mask = patch.value_declarations();
    let declares = !value_mask.is_empty() || !patch.inherit.is_empty();
    let inherited_changed = if declares || !tree.style_value_mask(node).is_empty() {
        !patch.inherited_changed(&previous).is_empty()
    } else {
        false
    };
    let next_opacity = patch.opacity.map(f32::to_bits);
    let next_visible = crate::style::computed::visible_declaration(&patch);
    let next_enabled = crate::style::computed::enabled_declaration(&patch);
    if inherited_changed {
        super::style::note_write(tree, node);
    }
    match tree.arena.get_mut(node) {
        Some(target) => target.set_style_patch(patch),
        None => return false,
    }
    super::style::set_value_mask(tree, node, value_mask);
    super::style::note_override_declaration_change(tree, node, previous_override);
    if repaint {
        tree.mark_paint(node);
    }
    if previous_visible != next_visible || previous_enabled != next_enabled {
        tree.mark_subtree_a11y(node);
    }
    let opacity_changed = previous_opacity != next_opacity;
    let visibility_needs_repaint = previous_visible != next_visible && next_visible != Some(false);
    if opacity_changed || visibility_needs_repaint {
        if opacity_changed && !visibility_needs_repaint && try_mark_effect_fx(tree, node) {
            return true;
        }
        if opacity_changed {
            tree.note_effect_repaint();
        }
        tree.invalidate_context(node, LogicalPoint::ZERO);
    } else if previous_visible != next_visible {
        tree.mark_paint(node);
    }
    true
}

pub(crate) fn interaction(tree: &NodeTree, node: NodeId) -> Option<&NodeInteraction> {
    tree.arena.get(node).and_then(|target| target.interaction())
}

pub(crate) fn ensure_interaction(
    tree: &mut NodeTree,
    node: NodeId,
) -> Option<&mut NodeInteraction> {
    tree.arena
        .get_mut(node)
        .map(|target| target.ensure_interaction())
}

#[cfg(test)]
pub(crate) fn is_hittable(tree: &NodeTree, node: NodeId) -> bool {
    tree.arena.get(node).is_some_and(|target| {
        let patch = target.style_patch();
        crate::style::computed::pointer_events_declaration(patch).unwrap_or(true)
            && crate::style::computed::enabled_declaration(patch).unwrap_or(true)
    })
}

pub(crate) fn is_effectively_interactive(tree: &NodeTree, node: NodeId) -> bool {
    tree.effective_pointer_events(node) && tree.effective_enabled(node)
}

pub(crate) fn note_hit_test_skip(tree: &NodeTree) {
    tree.hit_test_skips
        .set(tree.hit_test_skips.get().saturating_add(1));
}

pub(crate) fn hit_test_skips(tree: &NodeTree) -> u64 {
    tree.hit_test_skips.get()
}

pub(crate) fn focus_ring(tree: &NodeTree, node: NodeId) -> Option<crate::paint::style::FocusRing> {
    tree.arena
        .get(node)
        .and_then(|target| target.style_patch().focus_ring)
}

pub(crate) fn scroll_slot(tree: &NodeTree, node: NodeId) -> Option<ScrollSlot> {
    tree.interaction(node).and_then(|slot| slot.scroll)
}

pub(crate) fn scroll_slot_mut(tree: &mut NodeTree, node: NodeId) -> Option<&mut ScrollSlot> {
    tree.ensure_interaction(node)
        .and_then(|slot| slot.scroll.as_mut())
}

pub(crate) fn scroll_proxy(tree: &NodeTree, node: NodeId) -> Option<NodeId> {
    tree.interaction(node).and_then(|slot| slot.scroll_proxy)
}

pub(crate) fn set_scroll_proxy(tree: &mut NodeTree, node: NodeId, proxy: Option<NodeId>) -> bool {
    let Some(interaction) = tree.ensure_interaction(node) else {
        return false;
    };
    interaction.scroll_proxy = proxy;
    true
}
pub(crate) fn virtual_slot(tree: &NodeTree, node: NodeId) -> Option<&VirtualSlot> {
    tree.interaction(node)
        .and_then(|slot| slot.virtual_list.as_ref())
}

pub(crate) fn virtual_slot_mut(tree: &mut NodeTree, node: NodeId) -> Option<&mut VirtualSlot> {
    tree.ensure_interaction(node)
        .and_then(|slot| slot.virtual_list.as_mut())
}

#[cfg(test)]
pub(crate) fn set_style_for_test(tree: &mut NodeTree, node: NodeId, style: Style) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => {
            *target.style_mut() = style;
            true
        }
        None => false,
    }
}

#[cfg(test)]
pub(crate) fn set_style_patch_for_test(
    tree: &mut NodeTree,
    node: NodeId,
    patch: StylePatch,
) -> bool {
    tree.set_style_patch(node, patch)
}

#[cfg(test)]
pub(crate) fn edit_style_for_test(
    tree: &mut NodeTree,
    node: NodeId,
    edit: impl FnOnce(&mut Style),
) {
    if let Some(target) = tree.arena.get_mut(node) {
        edit(target.style_mut());
    }
}

pub(crate) struct TextDirtyQueue {
    nodes: Vec<NodeId>,
    seen: ahash::HashSet<NodeId>,
}

impl TextDirtyQueue {
    pub(crate) fn new() -> Self {
        Self {
            nodes: Vec::new(),
            seen: ahash::HashSet::default(),
        }
    }

    pub(crate) fn push(&mut self, node: NodeId) {
        if self.seen.insert(node) {
            self.nodes.push(node);
        }
    }

    #[must_use]
    pub(crate) fn contains(&self, node: NodeId) -> bool {
        self.seen.contains(&node)
    }

    pub(crate) fn take_into(&mut self, out: &mut Vec<NodeId>) {
        self.seen.clear();
        out.clear();
        out.append(&mut self.nodes);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.nodes.len()
    }
}

impl Default for TextDirtyQueue {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) struct TextSlot {
    pub block: Option<std::sync::Arc<crate::text::block::TextBlock>>,
    pub shaped: Option<std::sync::Arc<crate::text::shape::ShapedText>>,
    pub measure: Option<std::sync::Arc<crate::text::block::TextBlockMeasure>>,
    pub layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
    pub explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
    pub laid_width_bits: u32,
    pub dpi_epoch: u32,
    pub generation: u32,
    pub color_generation: u32,
    pub flags: u8,
}

impl TextSlot {
    pub(crate) fn laid(&self) -> bool {
        self.laid_width_bits != 0
    }

    pub(crate) fn block(&self) -> Option<&std::sync::Arc<crate::text::block::TextBlock>> {
        self.block.as_ref()
    }

    pub(crate) fn layout_key(&self) -> &crate::text::keys::LayoutKey {
        &self.layout_key
    }

    pub(crate) fn explicit_style(&self) -> &crate::text::ResolvedTextStyle {
        &self.explicit_style
    }

    pub(crate) fn dpi_epoch(&self) -> u32 {
        self.dpi_epoch
    }

    pub(crate) fn generation(&self) -> u32 {
        self.generation
    }

    pub(crate) fn color_generation(&self) -> u32 {
        self.color_generation
    }

    pub(crate) fn laid_width_bits(&self) -> u32 {
        self.laid_width_bits
    }

    pub(crate) fn raster_pending(&self) -> bool {
        self.flags & RASTER_PENDING != 0
    }

    pub(crate) fn reload_laid_block(
        &mut self,
        block: std::sync::Arc<crate::text::block::TextBlock>,
        layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
        explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
        laid_width: LogicalPx,
        generation: u32,
        color_generation: u32,
    ) {
        self.block = Some(block);
        self.layout_key = layout_key;
        self.explicit_style = explicit_style;
        self.laid_width_bits = laid_width.value().to_bits();
        self.generation = generation;
        self.color_generation = color_generation;
        self.flags = 0;
    }

    pub(crate) fn mark_raster_pending(
        &mut self,
        block: std::sync::Arc<crate::text::block::TextBlock>,
        layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
        explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
        laid_width: LogicalPx,
        generation: u32,
        color_generation: u32,
    ) {
        self.reload_laid_block(
            block,
            layout_key,
            explicit_style,
            laid_width,
            generation,
            color_generation,
        );
        self.flags = RASTER_PENDING;
    }
}

pub(crate) const RASTER_PENDING: u8 = 1;

const _: () = assert!(std::mem::size_of::<TextSlot>() <= 96);

#[cfg(test)]
mod tests {
    use super::{TextDirtyQueue, TextSlot, test_block_from_line};
    use crate::{
        math::{LogicalPx, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
        text::{TextContent, TextStylePatch},
    };

    fn text_tree(count: usize) -> (NodeTree, Vec<NodeId>) {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut nodes = Vec::with_capacity(count);
        for index in 0..count {
            let node = NodeBuilder::text(format!("t{index}"), TextStylePatch::new(px(12.0)))
                .build(&mut tree, root)
                .expect("text node");
            nodes.push(node);
        }
        (tree, nodes)
    }

    #[test]
    fn text_dirty_queue_dedupes_in_constant_time() {
        let (tree, nodes) = text_tree(10);
        let mut queue = TextDirtyQueue::new();
        for _ in 0..100 {
            for node in &nodes {
                queue.push(*node);
            }
        }
        assert_eq!(queue.len(), nodes.len(), "去重后恒为节点数");
        let mut out = Vec::new();
        queue.take_into(&mut out);
        assert_eq!(out.len(), nodes.len());
        assert_eq!(queue.len(), 0, "take 之后队列为空");
        queue.push(nodes[0]);
        assert_eq!(queue.len(), 1);
        let _ = tree;
    }

    #[test]
    fn text_content_and_layout_queues_are_separate() {
        let (mut tree, nodes) = text_tree(2);
        assert_eq!(tree.text_dirty_len(), 2);
        assert_eq!(tree.text_layout_dirty_len(), 0);

        let node = nodes[0];
        let content = TextContent::new("changed", TextStylePatch::new(px(12.0)));
        assert!(tree.set_text_content(node, content));
        assert_eq!(
            tree.text_dirty_len(),
            2,
            "同一节点重复标脏被 O(1) 去重（R12-13）"
        );

        let mut shaped = Vec::new();
        tree.take_text_dirty(&mut shaped);
        assert_eq!(tree.text_dirty_len(), 0);
        let mut layout = Vec::new();
        tree.take_text_layout_dirty(&mut layout);
        assert!(layout.is_empty(), "还没有快照 ⇒ 没有待重排的节点");
        assert_eq!(tree.invalidate_text_lines(), 0, "还没有 line 可失效");
    }

    #[test]
    fn text_slot_fits_the_budgeted_layout_and_run_header_stays_compact() {
        eprintln!(
            "TextSlot = {} B, RunHeader = {} B, LayoutLine = {} B",
            std::mem::size_of::<TextSlot>(),
            std::mem::size_of::<crate::text::RunHeader>(),
            std::mem::size_of::<crate::text::shape::LayoutLine>(),
        );
        assert!(
            std::mem::size_of::<TextSlot>() <= 96,
            "TextSlot 必须 ≤96 B（实际 {}）",
            std::mem::size_of::<TextSlot>()
        );
        assert_eq!(std::mem::size_of::<crate::text::RunHeader>(), 40);
        assert!(
            std::mem::size_of::<crate::text::RunHeader>() <= 48,
            "RunHeader 必须紧凑（实际 {}）",
            std::mem::size_of::<crate::text::RunHeader>()
        );
        assert_eq!(
            std::mem::size_of::<crate::text::shape::LayoutGlyph>(),
            12,
            "LayoutGlyph 必须保持 12 B（glyph id + x + y）"
        );
    }

    #[test]
    fn a_text_slot_without_a_laid_layout_is_not_drawable() {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let node =
            crate::node::builder::NodeBuilder::text("slot state", TextStylePatch::new(px(16.0)))
                .build(&mut tree, root)
                .expect("挂载成功");
        let content = TextContent::new("slot state", TextStylePatch::new(px(16.0)));
        let block = test_block_from_line(
            content.text.clone(),
            &crate::text::ShapedLine {
                text: content.text.clone(),
                lines: Vec::new(),
                width: LogicalPx::ZERO,
                height: LogicalPx::ZERO,
                first_baseline: None,
                atlas_generation: 0,
                color_atlas_generation: 0,
                font_stack_version: 1,
                scale: crate::math::DevicePixelRatio::ONE,
            },
            px(100.0),
            0,
            0,
        );
        let key = crate::text::keys::ShapeKey::new(&content, 1);
        let layout_key = std::sync::Arc::new(crate::text::keys::LayoutKey::new(
            key,
            px(100.0),
            &crate::text::ResolvedTextStyle::resolve(&TextStylePatch::new(px(16.0))),
        ));
        let style = crate::text::ResolvedTextStyle::new(&TextStylePatch::new(px(16.0)), &[]);
        assert!(tree.install_text_block(
            node,
            block,
            None,
            layout_key,
            std::sync::Arc::new(style),
            1,
            LogicalSize::ZERO,
        ));
        let slot = tree.text_slot(node).expect("文本槽");
        assert!(!slot.laid(), "注入形状后仍处于未布局状态");
        assert!(slot.block().is_some(), "形状后必须有段落模型");
    }
}

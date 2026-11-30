use std::sync::Arc;

use smallvec::SmallVec;
use smol_str::SmolStr;

use super::{BakedGeometryChunk, NodeKind, NodeTree};
#[cfg(test)]
use crate::paint::style::Style;
use crate::{
    error::EngineError,
    interaction::{NodeInteraction, ScrollSlot, VirtualSlot},
    math::{DeviceRect, LogicalPoint, LogicalPx, LogicalRect, LogicalSize, Transform, px},
    node::{dependency::ReadCtx, dirty::DirtyFlags, id::NodeId, signal::SignalId},
    paint::{extent::PaintedExtent, geometry::GeometryId, scene::LaneId, style::StylePatch},
    text::{TextContent, shape::ShapedText},
};

pub(crate) fn text_content(tree: &NodeTree, node: NodeId) -> Option<&TextContent> {
    tree.arena.get(node).and_then(|target| target.kind.text())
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
    let NodeKind::Canvas(existing) = &mut target.kind else {
        return false;
    };
    let fresh = Arc::new(canvas);
    let previous = std::mem::replace(existing, Arc::clone(&fresh));
    target.canvas_generation = target.canvas_generation.saturating_add(1);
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
        Some(target) => match &mut target.kind {
            NodeKind::Text(existing) => {
                **existing = content;
                tree.mark_text_dirty(node);
                true
            }
            _ => false,
        },
        None => false,
    }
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
        bytes += std::mem::size_of::<TextSlot>()
            + std::mem::size_of::<crate::text::ResolvedTextStyle>()
            + std::mem::size_of::<crate::text::keys::LayoutKey>()
            + 5 * std::mem::size_of::<usize>()
            + slot.runs_capacity() * std::mem::size_of::<crate::text::RunHeader>();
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

pub(crate) fn set_text_shaped(
    tree: &mut NodeTree,
    node: NodeId,
    shaped: std::sync::Arc<crate::text::shape::ShapedText>,
    layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
    explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
    dpi_epoch: u32,
    measured: LogicalSize,
) -> bool {
    let editable = tree.editable(node).is_some();
    let Some(target) = tree.arena.get_mut(node) else {
        return false;
    };
    let fixed_layout = target.layout_override().is_some();
    let previous = target.text_measured_size;
    let size_changed = !fixed_layout
        && (previous.width.value().to_bits() != measured.width.value().to_bits()
            || previous.height.value().to_bits() != measured.height.value().to_bits());
    let layout = std::sync::Arc::new(crate::text::shape::GlyphLayout::unlaid(shaped));
    let measure_layout = std::sync::Arc::clone(&layout);
    target.measure = Some(if editable {
        Box::new(move |known, available| measure_layout.shaped().measure_editable(known, available))
    } else {
        Box::new(move |known, available| measure_layout.shaped().measure(known, available))
    });
    target.text_measured_size = measured;

    let index = node.index() as usize;
    if tree.text_slots.len() <= index {
        tree.text_slots.resize_with(index + 1, || None);
    }
    let fresh = TextSlot {
        layout,
        layout_key,
        runs: SmallVec::new(),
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
    if size_changed {
        tree.mark_layout(node)
    } else {
        tree.mark_paint(node)
    }
}

#[cfg(test)]
fn test_shaped_for(content: &TextContent) -> std::sync::Arc<crate::text::shape::ShapedText> {
    std::sync::Arc::new(crate::text::shape::ShapedText::blank_for_text_test(
        content.text.clone(),
        content.style.clone(),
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
    let mut style = crate::text::ResolvedTextStyle::new(&content.style, content.runs());
    let mut runs: Vec<crate::text::ResolvedTextRun> = Vec::new();
    for shaped_line in &line.lines {
        for quad in &shaped_line.decorations {
            runs.push(crate::text::ResolvedTextRun {
                range: 0..0,
                color: content.style.color,
                decorations: crate::text::TextDecorations {
                    underline: Some(crate::text::TextDecoration {
                        color: Some(quad.color),
                        thickness: quad.rect.size.height,
                    }),
                    strikethrough: None,
                },
                background: None,
            });
        }
    }
    for shaped_line in &line.lines {
        for quad in &shaped_line.backgrounds {
            runs.push(crate::text::ResolvedTextRun {
                range: 0..0,
                color: content.style.color,
                decorations: crate::text::TextDecorations::default(),
                background: Some(crate::text::TextBackground {
                    color: quad.color,
                    corner_radius: quad.corner_radius,
                    padding_x: LogicalPx::ZERO,
                }),
            });
        }
    }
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
        &content.style,
    ));
    let layout = std::sync::Arc::new(test_layout(std::sync::Arc::clone(&shaped), line));
    let closure = std::sync::Arc::clone(&shaped);
    let editable = tree.editable(node).is_some();
    if let Some(target) = tree.arena.get_mut(node) {
        target.measure = Some(if editable {
            Box::new(move |known, available| closure.measure_editable(known, available))
        } else {
            Box::new(move |known, available| closure.measure(known, available))
        });
    }
    let index = node.index() as usize;
    if tree.text_slots.len() <= index {
        tree.text_slots.resize_with(index + 1, || None);
    }
    let fresh = TextSlot {
        layout,
        layout_key,
        runs: test_runs(line),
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
    slot.layout = std::sync::Arc::new(test_layout(
        std::sync::Arc::clone(slot.layout.shaped()),
        &line,
    ));
    slot.runs = test_runs(&line);
    slot.laid_width_bits = width.value().to_bits();
    slot.generation = line.atlas_generation;
    slot.color_generation = line.color_atlas_generation;
    slot.flags = 0;
    tree.mark_paint(node);
    true
}

#[cfg(test)]
pub(crate) fn text_line(tree: &NodeTree, node: NodeId) -> Option<crate::text::ShapedLine> {
    let slot = tree.text_slot(node)?;
    if !slot.laid() {
        return None;
    }
    let layout = slot.layout();
    let mut runs = slot.runs().iter();
    let mut lines = Vec::with_capacity(layout.lines.len());
    for line in &layout.lines {
        let mut items = Vec::with_capacity(line.items.len());
        for item in &line.items {
            match item {
                crate::text::shape::LayoutItem::GlyphRun(run) => {
                    let header = runs.next()?;
                    items.push(crate::text::ShapedTextItem::GlyphRun(
                        crate::text::ShapedGlyphRun::new(
                            header.color.unwrap_or(slot.explicit_style().color),
                            run.text_range.clone(),
                            std::sync::Arc::clone(&header.quads),
                        ),
                    ));
                }
                crate::text::shape::LayoutItem::InlineBox(inline) => {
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
            decorations: line.decoration_quads(slot.explicit_style()),
            backgrounds: line.background_quads(slot.explicit_style()),
        });
    }
    Some(crate::text::ShapedLine {
        text: layout.text.clone(),
        lines,
        width: layout.width,
        height: layout.height,
        first_baseline: layout.first_baseline,
        atlas_generation: slot.generation(),
        color_atlas_generation: slot.color_generation(),
        font_stack_version: layout.font_stack_version,
        scale: crate::math::DevicePixelRatio::ONE,
    })
}

pub(crate) fn text_content_width(tree: &NodeTree, node: NodeId) -> LogicalPx {
    tree.arena
        .get(node)
        .map_or(LogicalPx::ZERO, |target| target.text_content_width)
}

pub(crate) fn refresh_text_style(
    tree: &mut NodeTree,
    node: NodeId,
    explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
) -> bool {
    let Some(slot) = tree.text_slot(node) else {
        return false;
    };
    let mut colors = Vec::with_capacity(slot.runs.len());
    for line in &slot.layout.lines {
        for item in &line.items {
            if let crate::text::shape::LayoutItem::GlyphRun(run) = item {
                colors.push(explicit_style.color_at(&run.text_range));
            }
        }
    }
    let Some(slot) = tree.text_slot_mut(node) else {
        return false;
    };
    slot.explicit_style = explicit_style;
    for (header, color) in slot.runs.iter_mut().zip(colors) {
        header.color = Some(color);
    }
    tree.mark_paint(node);
    true
}

#[cfg(test)]
pub(crate) fn text_measured_size(tree: &NodeTree, node: NodeId) -> Option<LogicalSize> {
    tree.arena.get(node).map(|target| target.text_measured_size)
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

pub(crate) fn text_selection_rects(
    tree: &NodeTree,
    node: NodeId,
    anchor: usize,
    focus: usize,
) -> Result<Vec<LogicalRect>, EngineError> {
    let Some(target) = tree.arena.get(node) else {
        return Err(EngineError::StaleNode { node });
    };
    if target.kind.text().is_none() {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static("node is not a text node"),
        });
    }
    let Some(slot) = tree.text_slot(node) else {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static("text has not been shaped yet"),
        });
    };
    let shaped = slot.layout().shaped();
    let Some(content) = tree.text_content(node) else {
        return Err(EngineError::StaleNode { node });
    };
    let width = expected_layout_width(tree, shaped, node);
    Ok(shaped.selection_rects(width, content.style.alignment, anchor, focus))
}

pub(crate) fn text_caret_rect(
    tree: &NodeTree,
    node: NodeId,
    byte_index: usize,
) -> Result<LogicalRect, EngineError> {
    let Some(target) = tree.arena.get(node) else {
        return Err(EngineError::StaleNode { node });
    };
    if target.kind.text().is_none() {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static("node is not a text node"),
        });
    }
    let Some(slot) = tree.text_slot(node) else {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static("text has not been shaped yet"),
        });
    };
    let shaped = slot.layout().shaped();
    let Some(content) = tree.text_content(node) else {
        return Err(EngineError::StaleNode { node });
    };
    let text = content.text.as_str();
    if shaped.text() != text
        || !shaped.same_shaping_inputs(&content.style, content.runs())
        || shaped.inline_boxes() != content.inline_boxes.as_ref()
    {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static(
                "text content/style changed since the last shape; wait for the text pass",
            ),
        });
    }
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
    let expected_width = expected_layout_width(tree, shaped, node);
    if slot.laid_width_bits() != expected_width.value().to_bits() {
        return Err(EngineError::TextShape {
            node,
            detail: SmolStr::new_static(
                "text layout width changed since the last text pass; wait for the text pass",
            ),
        });
    }

    let mut rect = shaped.caret_rect(expected_width, content.style.alignment, byte_index);
    if rect.size.width <= LogicalPx::ZERO {
        rect.size.width = px(1.0);
    }
    if rect.size.height <= LogicalPx::ZERO {
        let style_size = content.style.size.max(px(1.0));
        let line_height = content.style.line_height.unwrap_or(1.0).max(0.0);
        rect.size.height = (style_size * line_height).max(px(1.0));
    }
    Ok(rect)
}

pub(crate) fn expected_layout_width(
    tree: &NodeTree,
    shaped: &ShapedText,
    node: NodeId,
) -> LogicalPx {
    let width = tree.text_content_width(node);
    if width > LogicalPx::ZERO {
        width
    } else {
        shaped.max_content_size().width
    }
}

pub(crate) fn laid_width(tree: &NodeTree, node: NodeId) -> Option<LogicalPx> {
    let slot = tree.text_slot(node)?;
    let width = expected_layout_width(tree, slot.layout().shaped(), node);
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
    if target.kind.text().is_none() {
        return Err(EngineError::StaleNode { node });
    }
    let Some(slot) = tree.text_slot(node) else {
        return Err(EngineError::StaleNode { node });
    };
    let Some(content) = tree.text_content(node) else {
        return Err(EngineError::StaleNode { node });
    };
    let shaped = slot.layout().shaped();
    if !slot.laid()
        || shaped.text() != content.text.as_str()
        || !shaped.same_shaping_inputs(&content.style, content.runs())
        || shaped.inline_boxes() != content.inline_boxes.as_ref()
    {
        return Err(EngineError::StaleNode { node });
    }
    let width = expected_layout_width(tree, shaped, node);
    if slot.laid_width_bits() != width.value().to_bits() {
        return Err(EngineError::StaleNode { node });
    }
    Ok(shaped.byte_index_at(width, content.style.alignment, local_point))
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
    tree.arena.get_mut(node)?.text_bind.take()
}

pub(crate) fn put_bind_text(
    tree: &mut NodeTree,
    node: NodeId,
    bind_text: Box<dyn Fn(&mut ReadCtx<'_>) -> SmolStr>,
) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => {
            target.text_bind = Some(bind_text);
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
        target.damage = target.damage.union(extra_damage);
    }
    Ok(())
}

pub(crate) fn content_offset(tree: &NodeTree, node: NodeId) -> LogicalPoint {
    tree.arena
        .get(node)
        .map_or(LogicalPoint::ZERO, |target| target.content_offset)
}

pub(crate) fn lane_of(tree: &NodeTree, node: NodeId) -> Option<LaneId> {
    tree.arena
        .get(node)
        .and_then(|target| target.lanes.first().copied())
}

pub(crate) fn lane_count(tree: &NodeTree, node: NodeId) -> usize {
    tree.arena.get(node).map_or(0, |target| target.lanes.len())
}

pub(crate) fn lane_at(tree: &NodeTree, node: NodeId, index: usize) -> Option<LaneId> {
    tree.arena
        .get(node)
        .and_then(|target| target.lanes.get(index).copied())
}

pub(crate) fn set_lane(tree: &mut NodeTree, node: NodeId, lane: LaneId) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.lanes.clear();
        target.lanes.push(lane);
    }
}

pub(crate) fn push_lane(tree: &mut NodeTree, node: NodeId, lane: LaneId) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.lanes.push(lane);
    }
}

pub(crate) fn truncate_lanes(tree: &mut NodeTree, node: NodeId, len: usize) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.lanes.truncate(len);
    }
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
        let is_canvas = matches!(target.kind(), NodeKind::Canvas(_));
        if is_canvas {
            tree.mark_paint(node);
        } else {
            tree.dirty_paint.insert(node);
            tree.dirty_settle.insert(node);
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

pub(crate) fn lane_offset(tree: &NodeTree, node: NodeId) -> LogicalPoint {
    tree.arena
        .get(node)
        .map_or(LogicalPoint::ZERO, |target| target.lane_offset)
}

pub(crate) fn set_lane_offset(tree: &mut NodeTree, node: NodeId, offset: LogicalPoint) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.lane_offset = offset;
    }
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
    tree.popup_transforms
        .get(node.index() as usize)
        .copied()
        .flatten()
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
    if tree.popup_transforms.len() <= index {
        tree.popup_transforms.resize_with(index + 1, || None);
    }
    tree.popup_transforms[index] = transform;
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
    if repaint {
        let previous_offset = previous.map_or(LogicalPoint::ZERO, |transform| transform.offset);
        let next_offset = transform.map_or(LogicalPoint::ZERO, |transform| transform.offset);
        let delta = LogicalPoint::new(
            previous_offset.x - next_offset.x,
            previous_offset.y - next_offset.y,
        );
        tree.invalidate_context(node, delta);
    }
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
    node: NodeId,
    screen_offset: LogicalPoint,
    bake_offset: LogicalPoint,
    clip_key: (u8, Option<DeviceRect>),
    inherited_opacity: f32,
    paint_scale: (f32, LogicalPoint),
) -> Option<super::PaintNodeState> {
    let target = tree.arena.get(node)?;
    let hidden = matches!(target.style.inner().display, taffy::style::Display::None)
        || target.style_patch().visible == Some(false);
    let needs_screen_bake = matches!(
        target.kind(),
        super::NodeKind::Geometry(_) | super::NodeKind::Canvas(_)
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
    let stored_screen_bounds = tree
        .baked_screen_bounds
        .get(node.index() as usize)
        .copied()
        .flatten();
    let opacity = inherited_opacity
        * match target.style_patch().opacity {
            Some(value) if value.is_nan() => 0.0,
            Some(value) => value.clamp(0.0, 1.0),
            None => 1.0,
        };
    let reusable = target.dirty.contains(DirtyFlags::REUSABLE)
        && tree.clip_key(node) == Some(clip_key)
        && target.lane_offset == effective_bake
        && target.paint_opacity == opacity
        && paint_scale_of(tree, node) == paint_scale
        && stored_screen_bounds == current_screen_bounds;
    let clip_bounds = (target.style.clip == crate::paint::style::Clip::Bounds).then(|| {
        target
            .layout
            .bounds
            .translate(LogicalPoint::new(-screen_offset.x, -screen_offset.y))
            .inset(target.layout.border)
    });
    let scroll = target
        .interaction
        .as_deref()
        .and_then(|slot| slot.scroll)
        .map(|slot| slot.offset);
    let geometry = match target.kind() {
        NodeKind::Geometry(id) => Some(*id),
        _ => None,
    };
    Some(super::PaintNodeState {
        hidden,
        reusable,
        lane: target.lanes.first().copied(),
        geometry,
        children: tree.children(node).len(),
        clip_bounds,
        scroll,
        needs_screen_bake,
        opacity,
    })
}

pub(crate) fn set_paint_opacity(tree: &mut NodeTree, node: NodeId, opacity: f32) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.paint_opacity = opacity;
    }
}

pub(crate) fn set_paint_scale(tree: &mut NodeTree, node: NodeId, scale: f32, pivot: LogicalPoint) {
    let index = node.index() as usize;
    if tree.paint_scales.len() <= index {
        tree.paint_scales
            .resize(index + 1, (1.0, LogicalPoint::ZERO));
    }
    tree.paint_scales[index] = (scale, pivot);
}

fn paint_scale_of(tree: &NodeTree, node: NodeId) -> (f32, LogicalPoint) {
    tree.paint_scales
        .get(node.index() as usize)
        .copied()
        .unwrap_or((1.0, LogicalPoint::ZERO))
}

pub(crate) fn clip_key(tree: &NodeTree, node: NodeId) -> Option<(u8, Option<DeviceRect>)> {
    tree.clip_keys.get(node.index() as usize).copied().flatten()
}

pub(crate) fn set_clip_key(tree: &mut NodeTree, node: NodeId, key: (u8, Option<DeviceRect>)) {
    let index = node.index() as usize;
    if tree.clip_keys.len() <= index {
        tree.clip_keys.resize_with(index + 1, || None);
    }
    tree.clip_keys[index] = Some(key);
}

pub(crate) fn clear_clip_key(tree: &mut NodeTree, node: NodeId) {
    let index = node.index() as usize;
    if let Some(slot) = tree.clip_keys.get_mut(index) {
        *slot = None;
    }
}

pub(crate) fn set_reusable(tree: &mut NodeTree, node: NodeId) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.dirty.insert(DirtyFlags::REUSABLE);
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
            target.dirty.remove(DirtyFlags::REUSABLE);
        }
    }
}

pub(crate) fn clear_lane(tree: &mut NodeTree, node: NodeId) {
    if let Some(target) = tree.arena.get_mut(node) {
        target.lanes.clear();
    }
}

pub(crate) fn drain_removed_lanes(tree: &mut NodeTree) -> std::vec::Drain<'_, LaneId> {
    tree.removed_lanes.drain(..)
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

pub(crate) fn has_a11y_bind(tree: &NodeTree, node: NodeId) -> bool {
    tree.a11y_slots
        .get(node.index() as usize)
        .and_then(|slot| slot.as_ref())
        .is_some_and(|slot| slot.bind.is_some())
}

pub(crate) fn take_bind_style(
    tree: &mut NodeTree,
    node: NodeId,
) -> Option<Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>> {
    tree.arena.get_mut(node)?.bind_style.take()
}

pub(crate) fn put_bind_style(
    tree: &mut NodeTree,
    node: NodeId,
    bind_style: Box<dyn Fn(&mut ReadCtx<'_>) -> StylePatch>,
) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => {
            target.bind_style = Some(bind_style);
            true
        }
        None => false,
    }
}

pub(crate) fn set_deps(tree: &mut NodeTree, node: NodeId, deps: SmallVec<[SignalId; 8]>) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => match &mut target.deps {
            Some(existing) => {
                existing.clear();
                existing.extend_from_slice(&deps);
            }
            None => target.deps = Some(Box::new(deps)),
        },
        None => return false,
    }
    true
}

fn set_reads_flag(tree: &mut NodeTree, node: NodeId, flag: u8, value: bool) -> bool {
    match tree.arena.get_mut(node) {
        Some(target) => {
            if value {
                target.reads |= flag;
            } else {
                target.reads &= !flag;
            }
            true
        }
        None => false,
    }
}

pub(crate) fn set_reads_focus(tree: &mut NodeTree, node: NodeId, reads_focus: bool) -> bool {
    set_reads_flag(tree, node, super::READS_FOCUS, reads_focus)
}

pub(crate) fn set_reads_hover(tree: &mut NodeTree, node: NodeId, reads_hover: bool) -> bool {
    set_reads_flag(tree, node, super::READS_HOVER, reads_hover)
}

pub(crate) fn set_reads_pressed(tree: &mut NodeTree, node: NodeId, reads_pressed: bool) -> bool {
    set_reads_flag(tree, node, super::READS_PRESSED, reads_pressed)
}

pub(crate) fn set_style_patch(tree: &mut NodeTree, node: NodeId, patch: StylePatch) -> bool {
    let Some(target) = tree.arena.get(node) else {
        return false;
    };
    let previous_opacity = target
        .style_patch
        .as_deref()
        .and_then(|patch| patch.opacity)
        .map(f32::to_bits);
    let previous_hidden = target.style_patch().visible == Some(false);
    let next_opacity = patch.opacity.map(f32::to_bits);
    let next_hidden = patch.visible == Some(false);
    let hidden_changed = previous_hidden != next_hidden;
    match tree.arena.get_mut(node) {
        Some(target) => match &mut target.style_patch {
            Some(existing) => **existing = patch,
            None => target.style_patch = Some(Box::new(patch)),
        },
        None => return false,
    }
    if previous_opacity != next_opacity || (hidden_changed && !next_hidden) {
        tree.invalidate_context(node, LogicalPoint::ZERO);
    } else if hidden_changed {
        tree.mark_paint(node);
    }
    true
}

pub(crate) fn has_visual_bind(tree: &NodeTree, node: NodeId) -> bool {
    tree.arena
        .get(node)
        .is_some_and(|target| target.bind_style.is_some() || target.text_bind.is_some())
}

pub(crate) fn interaction(tree: &NodeTree, node: NodeId) -> Option<&NodeInteraction> {
    tree.arena
        .get(node)
        .and_then(|target| target.interaction.as_deref())
}

pub(crate) fn ensure_interaction(
    tree: &mut NodeTree,
    node: NodeId,
) -> Option<&mut NodeInteraction> {
    tree.arena
        .get_mut(node)
        .map(|target| {
            target
                .interaction
                .get_or_insert_with(|| Box::new(NodeInteraction::new()))
        })
        .map(Box::as_mut)
}

pub(crate) fn is_hittable(tree: &NodeTree, node: NodeId) -> bool {
    tree.arena
        .get(node)
        .is_some_and(|target| target.style_patch().interactive != Some(false))
}

pub(crate) fn is_effectively_interactive(tree: &NodeTree, node: NodeId) -> bool {
    let mut cursor = Some(node);
    while let Some(current) = cursor {
        if !is_hittable(tree, current) {
            return false;
        }
        cursor = tree.arena.get(current).and_then(|target| target.parent);
    }
    true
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
            *target.style = style;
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
        edit(&mut target.style);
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
    pub layout: std::sync::Arc<crate::text::shape::GlyphLayout>,
    pub layout_key: std::sync::Arc<crate::text::keys::LayoutKey>,
    pub runs: SmallVec<[crate::text::RunHeader; 1]>,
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

    pub(crate) fn layout(&self) -> &crate::text::shape::GlyphLayout {
        &self.layout
    }

    pub(crate) fn layout_key(&self) -> &crate::text::keys::LayoutKey {
        &self.layout_key
    }

    pub(crate) fn runs(&self) -> &[crate::text::RunHeader] {
        self.runs.as_slice()
    }

    #[cfg(test)]
    pub(crate) fn runs_capacity(&self) -> usize {
        self.runs.capacity()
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

    pub(crate) fn reload_laid_layout(
        &mut self,
        layout: std::sync::Arc<crate::text::shape::GlyphLayout>,
        runs: SmallVec<[crate::text::RunHeader; 1]>,
        explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
        laid_width: LogicalPx,
        generation: u32,
        color_generation: u32,
    ) {
        self.layout = layout;
        self.runs = runs;
        self.explicit_style = explicit_style;
        self.laid_width_bits = laid_width.value().to_bits();
        self.generation = generation;
        self.color_generation = color_generation;
        self.flags = 0;
    }

    pub(crate) fn refresh_generation(
        &mut self,
        laid_width: LogicalPx,
        generation: u32,
        color_generation: u32,
    ) {
        self.laid_width_bits = laid_width.value().to_bits();
        self.generation = generation;
        self.color_generation = color_generation;
        self.flags = 0;
    }

    pub(crate) fn mark_raster_pending(
        &mut self,
        layout: std::sync::Arc<crate::text::shape::GlyphLayout>,
        runs: SmallVec<[crate::text::RunHeader; 1]>,
        explicit_style: std::sync::Arc<crate::text::ResolvedTextStyle>,
        laid_width: LogicalPx,
        generation: u32,
        color_generation: u32,
    ) {
        self.layout = layout;
        self.runs = runs;
        self.explicit_style = explicit_style;
        self.laid_width_bits = laid_width.value().to_bits();
        self.generation = generation;
        self.color_generation = color_generation;
        self.flags = RASTER_PENDING;
    }
}

pub(crate) const RASTER_PENDING: u8 = 1;

const _: () = assert!(std::mem::size_of::<TextSlot>() <= 104);

#[cfg(test)]
mod tests {
    use super::{TextDirtyQueue, TextSlot};
    use crate::{
        math::{LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId, tree::NodeTree},
        text::{TextContent, TextStyle},
    };

    fn text_tree(count: usize) -> (NodeTree, Vec<NodeId>) {
        let mut tree = NodeTree::new();
        let root = tree.root();
        let mut nodes = Vec::with_capacity(count);
        for index in 0..count {
            let node = NodeBuilder::text(format!("t{index}"), TextStyle::new(px(12.0)))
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
        let content = TextContent::new("changed", TextStyle::new(px(12.0)));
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
            std::mem::size_of::<TextSlot>() <= 104,
            "TextSlot 必须 ≤104 B（实际 {}）",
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
        let node = crate::node::builder::NodeBuilder::text("slot state", TextStyle::new(px(16.0)))
            .build(&mut tree, root)
            .expect("挂载成功");
        let shaped = std::sync::Arc::new(crate::text::shape::ShapedText::blank_for_text_test(
            smol_str::SmolStr::new_static("slot state"),
            TextStyle::new(px(16.0)),
        ));
        let key = crate::text::keys::ShapeKey::new(
            &TextContent::new("slot state", TextStyle::new(px(16.0))),
            1,
        );
        let layout_key = std::sync::Arc::new(crate::text::keys::LayoutKey::new(
            key,
            px(100.0),
            &TextStyle::new(px(16.0)),
        ));
        let style = crate::text::ResolvedTextStyle::new(&TextStyle::new(px(16.0)), &[]);
        assert!(tree.set_text_shaped(
            node,
            shaped,
            layout_key,
            std::sync::Arc::new(style),
            1,
            LogicalSize::ZERO,
        ));
        let slot = tree.text_slot(node).expect("文本槽");
        assert!(!slot.laid(), "注入形状后仍处于未布局状态");
        assert!(slot.layout().lines.is_empty(), "未布局的占位布局没有行");
        assert!(slot.runs().is_empty(), "未布局时没有 run");
    }
}

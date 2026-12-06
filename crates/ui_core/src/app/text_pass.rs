use smallvec::SmallVec;

use super::App;
use crate::{
    error::EngineError,
    text::{
        FontStack, FontStackStatus, TextDiagnostic, TextLayoutReport, TextPassReport,
        cache::ShapeKey,
        keys::{LayoutKey, TextLayoutKey},
    },
    window::WindowId,
};

pub(crate) struct TextRuntime {
    pub text: crate::text::context::TextContext,
    pub raster: crate::text::raster::GlyphRasterizer,
    pub text_cache: crate::text::cache::TextCache,
    pub text_budget_frames: u8,
    pub glyph_atlas: crate::text::atlas::GlyphAtlasPages,
    pub atlas_fanout: usize,
    pub atlas_epoch_seen: u32,
    pub color_atlas_epoch_seen: u32,
    pub glyph_pages: Vec<Vec<u8>>,
    pub color_glyph_pages: Vec<Vec<u8>>,
    pub text_dirty_scratch: Vec<crate::node::id::NodeId>,
    pub text_layout_scratch: Vec<crate::node::id::NodeId>,
    pub dpi_epochs: ahash::HashMap<WindowId, u32>,
    pub image_dpi_epochs: ahash::HashMap<WindowId, u32>,
    pub image_array_established: Option<crate::render::AtlasArraySpec>,
    pub image_growth_deferrals: u32,
    pub packed: Vec<u8>,
    pub atlas_boundary: crate::text::atlas::AtlasFrameBoundaryPlan,
    #[cfg(feature = "perf-probe")]
    pub atlas_epoch_bumps_seen: u32,
}

impl TextRuntime {
    pub(crate) fn new() -> Self {
        Self {
            text: crate::text::context::TextContext::new(),
            raster: crate::text::raster::GlyphRasterizer::new(),
            text_cache: crate::text::cache::TextCache::new(),
            text_budget_frames: crate::text::atlas::RasterBudget::DPR_SWITCH_FRAMES as u8,
            glyph_atlas: crate::text::atlas::GlyphAtlasPages::new(),
            atlas_fanout: 0,
            atlas_epoch_seen: 0,
            color_atlas_epoch_seen: 0,
            glyph_pages: Vec::new(),
            color_glyph_pages: Vec::new(),
            text_dirty_scratch: Vec::new(),
            text_layout_scratch: Vec::new(),
            dpi_epochs: ahash::HashMap::default(),
            image_dpi_epochs: ahash::HashMap::default(),
            image_array_established: None,
            image_growth_deferrals: 0,
            packed: Vec::new(),
            atlas_boundary: crate::text::atlas::AtlasFrameBoundaryPlan::default(),
            #[cfg(feature = "perf-probe")]
            atlas_epoch_bumps_seen: 0,
        }
    }

    pub(crate) fn begin_frame(&mut self) {
        self.glyph_atlas.begin_next_frame();
    }

    pub(crate) fn plan_atlas_frame_boundary(
        &mut self,
        in_screen: &ahash::HashSet<crate::paint::atlas::AtlasPageKey>,
    ) {
        let protected = self.glyph_atlas.protected_pages(in_screen);
        self.atlas_boundary = self.glyph_atlas.plan_frame_boundary(&protected);
        self.glyph_atlas
            .apply_frame_boundary(&mut self.atlas_boundary);
    }
}

impl Default for TextRuntime {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn upload_atlas_pages(app: &mut App) {
    app.upload_glyph_page();
    app.upload_color_glyph_page();
    app.upload_image_page();
}

pub(crate) fn upload_glyph_page(app: &mut App) {
    upload_glyph_atlas(app, crate::paint::atlas::AtlasKind::Glyph);
}

pub(crate) fn upload_color_glyph_page(app: &mut App) {
    upload_glyph_atlas(app, crate::paint::atlas::AtlasKind::ColorGlyph);
}

fn atlas_page_count(app: &App, kind: crate::paint::atlas::AtlasKind) -> u16 {
    if kind == crate::paint::atlas::AtlasKind::ColorGlyph {
        app.text_runtime.glyph_atlas.color_page_count()
    } else {
        app.text_runtime.glyph_atlas.page_count()
    }
}

fn atlas_page_extent(app: &App, kind: crate::paint::atlas::AtlasKind) -> u32 {
    if kind == crate::paint::atlas::AtlasKind::ColorGlyph {
        app.text_runtime.glyph_atlas.color_page_extent()
    } else {
        app.text_runtime.glyph_atlas.page_extent()
    }
}

fn reset_glyph_buffers(app: &mut App, kind: crate::paint::atlas::AtlasKind) {
    if kind == crate::paint::atlas::AtlasKind::ColorGlyph {
        app.text_runtime.color_glyph_pages.clear();
    } else {
        app.text_runtime.glyph_pages.clear();
    }
}

fn upload_glyph_atlas(app: &mut App, kind: crate::paint::atlas::AtlasKind) {
    use crate::{
        paint::atlas::AtlasKind,
        render::{AtlasArraySpec, atlas::texel_bytes},
    };

    let layers = atlas_page_count(app, kind);
    let has_records =
        kind != AtlasKind::ColorGlyph || app.text_runtime.glyph_atlas.has_color_records();
    if layers == 0 || !has_records {
        reset_glyph_buffers(app, kind);
        for window in app.window_set.windows.values_mut() {
            window.clear_all_atlas_rects(kind);
            window.mark_atlas_page_stale(kind);
        }
        return;
    }
    let extent = atlas_page_extent(app, kind);
    let texel = texel_bytes(kind);
    let len = extent as usize * extent as usize * texel as usize;
    let target = AtlasArraySpec {
        page: extent,
        layers: u32::from(layers),
    };
    let full_rects = crate::render::DirtyRects::full();

    let App {
        window_set,
        text_runtime,
        ..
    } = app;
    let windows = &mut window_set.windows;
    let TextRuntime {
        glyph_atlas,
        glyph_pages,
        color_glyph_pages,
        ..
    } = text_runtime;
    let buffers = if kind == AtlasKind::ColorGlyph {
        color_glyph_pages
    } else {
        glyph_pages
    };
    buffers.resize_with(usize::from(layers), Vec::new);
    let content_epochs: Vec<u64> = (0..layers)
        .map(|layer| {
            glyph_atlas
                .device_page(kind, layer)
                .map_or(0, |page| page.content_epoch)
        })
        .collect();
    for buffer in buffers.iter_mut() {
        if buffer.len() != len {
            buffer.clear();
            buffer.resize(len, 0);
        }
    }

    for window in windows.values_mut() {
        if !window.has_renderer() {
            continue;
        }
        let array_missing = !window.atlas_page_matches(kind, target);
        let missing: Vec<u16> = if array_missing {
            (0..layers).collect()
        } else {
            (0..layers)
                .filter(|layer| {
                    window.glyph_layer_needs_upload(
                        kind,
                        *layer,
                        content_epochs[usize::from(*layer)],
                    )
                })
                .collect()
        };
        if missing.is_empty() || !window.atlas_idle(kind) {
            continue;
        }
        let mut enqueued = Vec::with_capacity(missing.len());
        for layer in &missing {
            let buffer = &mut buffers[usize::from(*layer)];
            buffer.fill(0);
            if kind == AtlasKind::ColorGlyph {
                glyph_atlas.write_color_page(*layer, buffer, extent);
            } else {
                glyph_atlas.write_page(*layer, buffer, extent);
            }
            if !window.queue_atlas_upload(kind, *layer, target, buffer, full_rects.clone()) {
                break;
            }
            #[cfg(test)]
            window.add_atlas_upload_bytes(len as u64);
            enqueued.push(*layer);
        }
        if enqueued.len() == missing.len() {
            window.mark_atlas_page_received(kind, target);
            for layer in enqueued {
                window.mark_glyph_layer_content(kind, layer, content_epochs[usize::from(layer)]);
                window.clear_atlas_rects(kind, layer);
            }
        }
    }
}

const IMAGE_GROWTH_DEFER_LIMIT: u32 = 8;

pub(crate) fn upload_image_page(app: &mut App) {
    use crate::{
        paint::atlas::{AtlasKind, MAX_IMAGE_PAGES},
        render::AtlasArraySpec,
    };

    let page_count = app.resources.page_count();
    if page_count == 0 {
        for window in app.window_set.windows.values_mut() {
            if window.has_renderer() {
                window.set_image_drawable_layers(0);
            }
        }
        return;
    }
    let extent = app.resources.page_extent();
    debug_assert!(extent > 0, "image atlas page must be non-empty");
    debug_assert!(
        page_count <= usize::from(MAX_IMAGE_PAGES),
        "image atlas pages must respect MAX_IMAGE_PAGES"
    );
    let layers = u16::try_from(page_count).expect("image atlas page count fits u16");
    let target = AtlasArraySpec {
        page: extent,
        layers: u32::from(layers),
    };

    let dirty: Vec<crate::render::DirtyRects> = (0..layers)
        .map(|layer| app.resources.take_dirty_rects_at(layer).unwrap_or_default())
        .collect();
    let has_rects = dirty.iter().any(|rects| !rects.is_empty());
    let full_rects = crate::render::DirtyRects::full();

    let established = app.text_runtime.image_array_established;
    let bootstrap = established.is_none();
    let needs_growth =
        established.is_none_or(|spec| spec.page != target.page || spec.layers < target.layers);
    if needs_growth {
        let blocked: Vec<crate::window::WindowId> = app
            .window_set
            .windows
            .iter()
            .filter(|(_, window)| {
                window.has_renderer()
                    && (bootstrap || window.atlas_participating())
                    && !window.atlas_idle(AtlasKind::Image)
            })
            .map(|(id, _)| *id)
            .collect();
        if !blocked.is_empty() {
            app.text_runtime.image_growth_deferrals =
                app.text_runtime.image_growth_deferrals.saturating_add(1);
            let degraded = app.text_runtime.image_growth_deferrals >= IMAGE_GROWTH_DEFER_LIMIT;
            if !degraded {
                for window in app.window_set.windows.values_mut() {
                    if !window.has_renderer() {
                        continue;
                    }
                    if has_rects {
                        for layer in 0..layers {
                            window
                                .atlas_rects_mut(AtlasKind::Image, layer)
                                .merge_from(&dirty[usize::from(layer)]);
                        }
                    }
                    let drawable = window.image_array_spec().map_or(0, |spec| spec.layers);
                    window.set_image_drawable_layers(drawable);
                }
                for id in blocked {
                    if let Some(window) = app.window_set.windows.get_mut(&id) {
                        window.request_full_repaint();
                    }
                }
                app.dispatcher.wake();
                return;
            }
            for window in app.window_set.windows.values_mut() {
                if (bootstrap || window.atlas_participating())
                    && !window.atlas_idle(AtlasKind::Image)
                {
                    window.mark_atlas_page_stale(AtlasKind::Image);
                    window.set_image_drawable_layers(0);
                }
            }
        }
        let mut advanced = false;
        {
            let App {
                resources,
                window_set,
                ..
            } = app;
            let windows = &mut window_set.windows;
            for window in windows.values_mut() {
                if !window.has_renderer() {
                    continue;
                }
                if (!bootstrap && !window.atlas_participating())
                    || !window.atlas_idle(AtlasKind::Image)
                {
                    let drawable = window.image_array_spec().map_or(0, |spec| spec.layers);
                    window.set_image_drawable_layers(drawable);
                    continue;
                }
                let mut enqueued = Vec::with_capacity(page_count);
                for layer in 0..layers {
                    let Some((dims, pixels)) = resources.page_pixels_at(layer) else {
                        break;
                    };
                    debug_assert_eq!(
                        (dims.0, dims.1),
                        (extent, extent),
                        "image atlas page must be square and uniform"
                    );
                    if !window.queue_atlas_upload(
                        AtlasKind::Image,
                        layer,
                        target,
                        pixels,
                        full_rects.clone(),
                    ) {
                        break;
                    }
                    enqueued.push(layer);
                }
                if enqueued.len() == page_count {
                    window.mark_atlas_page_received(AtlasKind::Image, target);
                    for layer in enqueued {
                        window.mark_image_layer_received(layer);
                    }
                    window.clear_all_atlas_rects(AtlasKind::Image);
                    window.set_image_drawable_layers(target.layers);
                    advanced = true;
                } else {
                    window.set_image_drawable_layers(0);
                }
            }
        }
        if advanced {
            app.text_runtime.image_array_established = Some(target);
            app.text_runtime.image_growth_deferrals = 0;
        }
        return;
    }

    {
        let App {
            resources,
            window_set,
            text_runtime,
            ..
        } = app;
        let windows = &mut window_set.windows;
        let packed = &mut text_runtime.packed;
        for window in windows.values_mut() {
            if !window.has_renderer() {
                continue;
            }
            if !window.atlas_participating() {
                if has_rects {
                    for layer in 0..layers {
                        window
                            .atlas_rects_mut(AtlasKind::Image, layer)
                            .merge_from(&dirty[usize::from(layer)]);
                    }
                }
                let drawable = window.image_array_spec().map_or(0, |spec| spec.layers);
                window.set_image_drawable_layers(drawable);
                continue;
            }
            let received = window.image_array_spec();
            let array_missing = received != Some(target);
            let missing_layers =
                array_missing || (0..layers).any(|layer| !window.image_layer_received(layer));
            if missing_layers {
                if has_rects {
                    for layer in 0..layers {
                        window
                            .atlas_rects_mut(AtlasKind::Image, layer)
                            .merge_from(&dirty[usize::from(layer)]);
                    }
                }
                if !window.atlas_idle(AtlasKind::Image) {
                    window.set_image_drawable_layers(received.map_or(0, |spec| spec.layers));
                    continue;
                }
                let mut enqueued = Vec::with_capacity(page_count);
                for layer in 0..layers {
                    if !array_missing && window.image_layer_received(layer) {
                        continue;
                    }
                    let Some((dims, pixels)) = resources.page_pixels_at(layer) else {
                        break;
                    };
                    debug_assert_eq!(
                        (dims.0, dims.1),
                        (extent, extent),
                        "image atlas page must be square and uniform"
                    );
                    if !window.queue_atlas_upload(
                        AtlasKind::Image,
                        layer,
                        target,
                        pixels,
                        full_rects.clone(),
                    ) {
                        break;
                    }
                    enqueued.push(layer);
                }
                let needed: usize = if array_missing {
                    page_count
                } else {
                    (0..layers)
                        .filter(|layer| !window.image_layer_received(*layer))
                        .count()
                };
                if enqueued.len() == needed {
                    window.mark_atlas_page_received(AtlasKind::Image, target);
                    for layer in enqueued {
                        window.mark_image_layer_received(layer);
                        window.clear_atlas_rects(AtlasKind::Image, layer);
                    }
                    if array_missing {
                        window.clear_all_atlas_rects(AtlasKind::Image);
                    }
                    window.set_image_drawable_layers(target.layers);
                } else {
                    window.set_image_drawable_layers(received.map_or(0, |spec| spec.layers));
                }
                continue;
            }
            window.set_image_drawable_layers(target.layers);
            let idle = window.atlas_idle(AtlasKind::Image);
            if !idle {
                if has_rects {
                    for layer in 0..layers {
                        window
                            .atlas_rects_mut(AtlasKind::Image, layer)
                            .merge_from(&dirty[usize::from(layer)]);
                    }
                }
                continue;
            }
            for layer in 0..layers {
                if has_rects {
                    window
                        .atlas_rects_mut(AtlasKind::Image, layer)
                        .merge_from(&dirty[usize::from(layer)]);
                }
                if window.atlas_rects(AtlasKind::Image, layer).is_empty() {
                    continue;
                }
                let Some((dims, pixels)) = resources.page_pixels_at(layer) else {
                    window.clear_atlas_rects(AtlasKind::Image, layer);
                    continue;
                };
                debug_assert_eq!((dims.0, dims.1), (extent, extent));
                if window.atlas_rects(AtlasKind::Image, layer).is_full() {
                    if window.queue_atlas_upload(
                        AtlasKind::Image,
                        layer,
                        target,
                        pixels,
                        full_rects.clone(),
                    ) {
                        window.clear_atlas_rects(AtlasKind::Image, layer);
                    }
                    continue;
                }
                let mut buf = std::mem::take(packed);
                crate::render::atlas::pack_rects(
                    pixels,
                    extent,
                    4,
                    window.atlas_rects(AtlasKind::Image, layer),
                    &mut buf,
                );
                let rects = window.atlas_rects(AtlasKind::Image, layer).clone();
                if window.queue_atlas_upload(AtlasKind::Image, layer, target, &buf, rects) {
                    window.clear_atlas_rects(AtlasKind::Image, layer);
                }
                *packed = buf;
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn glyph_page_pixels(app: &App) -> ((u32, u32), Vec<u8>) {
    let page = app.text_runtime.glyph_atlas.page_extent();
    let mut pixels = vec![0u8; (page as usize) * (page as usize)];
    app.text_runtime
        .glyph_atlas
        .write_page(0, &mut pixels, page);
    ((page, page), pixels)
}

#[cfg(feature = "test-support")]
pub(crate) fn glyph_page_pixels_all(app: &App) -> Vec<((u32, u32), Vec<u8>)> {
    let extent = app.text_runtime.glyph_atlas.page_extent();
    (0..app.text_runtime.glyph_atlas.page_count())
        .map(|layer| {
            let mut pixels = vec![0u8; (extent as usize) * (extent as usize)];
            app.text_runtime
                .glyph_atlas
                .write_page(layer, &mut pixels, extent);
            ((extent, extent), pixels)
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn color_glyph_page_pixels(app: &App) -> Option<((u32, u32), Vec<u8>)> {
    if app.text_runtime.glyph_atlas.color_page_count() == 0
        || !app.text_runtime.glyph_atlas.has_color_records()
    {
        return None;
    }
    let page = app.text_runtime.glyph_atlas.color_page_extent();
    let mut pixels = vec![0u8; (page as usize) * (page as usize) * 4];
    app.text_runtime
        .glyph_atlas
        .write_color_page(0, &mut pixels, page);
    Some(((page, page), pixels))
}

#[cfg(feature = "test-support")]
pub(crate) fn color_glyph_page_pixels_all(app: &App) -> Vec<((u32, u32), Vec<u8>)> {
    if !app.text_runtime.glyph_atlas.has_color_records() {
        return Vec::new();
    }
    let extent = app.text_runtime.glyph_atlas.color_page_extent();
    (0..app.text_runtime.glyph_atlas.color_page_count())
        .map(|layer| {
            let mut pixels = vec![0u8; (extent as usize) * (extent as usize) * 4];
            app.text_runtime
                .glyph_atlas
                .write_color_page(layer, &mut pixels, extent);
            ((extent, extent), pixels)
        })
        .collect()
}

#[cfg(feature = "test-support")]
pub(crate) fn resource_page_pixels_all(app: &App) -> Vec<((u32, u32), &[u8])> {
    (0..app.resources.page_count() as u16)
        .filter_map(|page| app.resources.page_pixels_at(page))
        .collect()
}

fn pending_dirty_rect_count(app: &App) -> usize {
    app.text_runtime.glyph_atlas.dirty_span_count()
}

pub(crate) fn refresh_text(
    app: &mut App,
    window: WindowId,
) -> Option<Result<TextPassReport, EngineError>> {
    let App {
        window_set,
        text_runtime,
        ..
    } = app;
    let windows = &mut window_set.windows;
    let TextRuntime {
        text,
        text_dirty_scratch,
        dpi_epochs,
        text_cache,
        text_budget_frames,
        ..
    } = text_runtime;
    let window_id = window;
    let dpi_epoch = windows.get(&window_id)?.dpi_epoch();
    if dpi_epochs.get(&window_id).copied().unwrap_or(0) != dpi_epoch {
        dpi_epochs.insert(window_id, dpi_epoch);
        *text_budget_frames = crate::text::atlas::RasterBudget::DPR_SWITCH_FRAMES as u8;
        if let Some(target) = windows.get_mut(&window_id) {
            let resubmitted = target.tree_mut().invalidate_text_lines();
            note_resubmitted_chunks(target, resubmitted);
        }
    }
    let font_stack_version = text.font_stack_version();
    let scale = windows.get(&window_id)?.scale();

    let window = windows.get_mut(&window_id)?;
    let tree = window.tree_mut();
    let mut report = TextPassReport::default();
    let known = taffy::Size {
        width: None,
        height: None,
    };
    let available = taffy::Size {
        width: taffy::AvailableSpace::MaxContent,
        height: taffy::AvailableSpace::MaxContent,
    };

    let mut index = 0usize;
    tree.take_text_dirty(text_dirty_scratch);
    let dirty: &[crate::node::id::NodeId] = text_dirty_scratch;
    while index < dirty.len() {
        let node = dirty[index];
        index += 1;
        let Some(mut content) = tree.text_content(node).cloned() else {
            continue;
        };
        let edit_range = tree.take_text_edit_range(node);
        content.style = tree.effective_text_style(node, &content.style);
        let editable = tree.editable(node).is_some();
        let resolved_style = crate::text::ResolvedTextStyle::new(&content.style, content.runs());
        let shape_key = ShapeKey::new(&content, font_stack_version);
        let content_width = tree.text_content_width(node);
        let whole_fallback = resolved_style.max_lines().is_some()
            || resolved_style.overflow == crate::text::TextOverflow::Ellipsis;

        if let Some(placeholder) = tree
            .editable(node)
            .and_then(|editable| editable.placeholder_content())
        {
            let (placeholder_shaped, _hit) = text.shape_cached(&placeholder);
            if tree.editable_mut(node).is_some_and(|editable| {
                editable.ensure_placeholder(placeholder, placeholder_shaped)
            }) {
                tree.mark_text_layout_dirty(node);
            }
        }

        let mut current_block = tree.text_slot(node).and_then(|slot| slot.block.clone());
        let current_shaped = tree.text_slot(node).and_then(|slot| slot.shaped.clone());
        let same_shape = tree.text_slot(node).is_some_and(|slot| {
            slot.layout_key().shape() == shape_key && slot.dpi_epoch() == dpi_epoch
        });
        let text_same = current_block
            .as_ref()
            .is_some_and(|block| block.text() == content.text.as_str());

        if whole_fallback {
            let (shaped, hit) = text.shape_cached(&content);
            let width = if content_width > crate::math::LogicalPx::ZERO {
                content_width
            } else {
                shaped.max_content_size().width
            };
            let expected_layout = LayoutKey::new(shape_key, width, &resolved_style);
            let unchanged = same_shape
                && current_shaped
                    .as_ref()
                    .is_some_and(|cached| std::sync::Arc::ptr_eq(cached, &shaped))
                && tree
                    .text_slot(node)
                    .is_some_and(|slot| slot.layout_key() == &expected_layout);
            if unchanged {
                if hit {
                    report.reused += 1;
                }
                let style_changed = tree
                    .text_slot(node)
                    .is_some_and(|slot| slot.explicit_style() != &resolved_style);
                if style_changed {
                    tree.refresh_text_style(node, std::sync::Arc::new(resolved_style));
                }
                report.skipped += 1;
                continue;
            }
            let measured = if editable {
                shaped.measure_editable(known, available)
            } else {
                shaped.measure(known, available)
            };
            let block = build_full_block(
                text,
                text_cache,
                &mut report,
                &content,
                &resolved_style,
                width,
                font_stack_version,
                scale,
                Some(std::sync::Arc::clone(&shaped)),
            );
            tree.install_text_block(
                node,
                block,
                Some(shaped),
                std::sync::Arc::new(expected_layout),
                std::sync::Arc::new(resolved_style),
                dpi_epoch,
                measured,
            );
            continue;
        }

        let laid_width = if content_width > crate::math::LogicalPx::ZERO {
            content_width
        } else {
            current_block
                .as_ref()
                .map_or(crate::math::LogicalPx::ZERO, |block| {
                    block.max_content_width()
                })
        };
        let expected_layout = LayoutKey::new(shape_key, laid_width, &resolved_style);
        let unchanged = same_shape
            && current_shaped.is_none()
            && text_same
            && tree
                .text_slot(node)
                .is_some_and(|slot| slot.layout_key() == &expected_layout);
        if unchanged {
            let style_changed = tree
                .text_slot(node)
                .is_some_and(|slot| slot.explicit_style() != &resolved_style);
            report.reused += 1;
            if style_changed {
                tree.refresh_text_style(node, std::sync::Arc::new(resolved_style));
            }
            report.skipped += 1;
            continue;
        }

        if editable
            && content_width > crate::math::LogicalPx::ZERO
            && tree.text_slot(node).is_some_and(|slot| {
                slot.explicit_style() == &resolved_style && slot.dpi_epoch() == dpi_epoch
            })
            && tree
                .text_slot(node)
                .and_then(|slot| slot.block.as_ref())
                .is_some_and(|block| block.font_stack_version() == font_stack_version)
            && let Some(range) = edit_range.clone()
        {
            drop(current_block);
            let Some(mut block_arc) = tree.text_slot_mut(node).and_then(|slot| slot.block.take())
            else {
                continue;
            };
            let updated = try_update_block_in_place(
                text,
                text_cache,
                &mut report,
                &mut block_arc,
                &content,
                &resolved_style,
                range,
                content_width,
                scale,
            );
            if let Some(edited_paragraph) = updated {
                let measured = measure_block(&block_arc, editable);
                let expected_layout = LayoutKey::new(shape_key, content_width, &resolved_style);
                tree.reload_text_block_in_place(
                    node,
                    block_arc,
                    std::sync::Arc::new(expected_layout),
                    std::sync::Arc::new(resolved_style),
                    dpi_epoch,
                    measured,
                    edited_paragraph,
                );
                continue;
            }
            if let Some(slot) = tree.text_slot_mut(node) {
                slot.block = Some(block_arc);
            }
            current_block = tree.text_slot(node).and_then(|slot| slot.block.clone());
        }
        let metrics_unchanged = tree.text_slot(node).is_some_and(|slot| {
            slot.explicit_style() == &resolved_style && slot.dpi_epoch() == dpi_epoch
        }) && current_block
            .as_ref()
            .is_some_and(|block| block.font_stack_version() == font_stack_version);
        let incremental = if content_width > crate::math::LogicalPx::ZERO && metrics_unchanged {
            current_block
                .as_ref()
                .zip(edit_range)
                .and_then(|(old, range)| {
                    build_incremental_block(
                        text,
                        text_cache,
                        &mut report,
                        old,
                        &content,
                        &resolved_style,
                        range,
                        content_width,
                        font_stack_version,
                        scale,
                    )
                })
        } else {
            None
        };
        let block = incremental.unwrap_or_else(|| {
            build_full_block(
                text,
                text_cache,
                &mut report,
                &content,
                &resolved_style,
                content_width,
                font_stack_version,
                scale,
                None,
            )
        });
        let expected_layout = LayoutKey::new(shape_key, block.laid_width(), &resolved_style);
        let measured = measure_block(&block, editable);
        tree.install_text_block(
            node,
            block,
            None,
            std::sync::Arc::new(expected_layout),
            std::sync::Arc::new(resolved_style),
            dpi_epoch,
            measured,
        );
    }
    report.dirty_spans = pending_dirty_rect_count(app);
    Some(Ok(report))
}

fn empty_line_height(style: &crate::text::ResolvedTextStyle) -> crate::math::LogicalPx {
    style.size * style.line_height.unwrap_or(1.0)
}

fn block_diagnostics(content: &crate::text::TextContent) -> Vec<TextDiagnostic> {
    if content.normalized_runs() > 0 {
        vec![TextDiagnostic::InvalidTextRun {
            runs: usize::from(content.normalized_runs()),
        }]
    } else {
        Vec::new()
    }
}

fn measure_block(
    block: &crate::text::block::TextBlock,
    editable: bool,
) -> crate::math::LogicalSize {
    let known = taffy::Size {
        width: None,
        height: None,
    };
    let available = taffy::Size {
        width: taffy::AvailableSpace::MaxContent,
        height: taffy::AvailableSpace::MaxContent,
    };
    if editable {
        block.measure_editable(known, available)
    } else {
        block.measure(known, available)
    }
}

fn paragraph_layout_for(
    text_context: &mut crate::text::context::TextContext,
    text_cache: &mut crate::text::cache::TextCache,
    report: &mut TextPassReport,
    paragraph: &crate::text::TextContent,
    style: &crate::text::ResolvedTextStyle,
    width: crate::math::LogicalPx,
    scale: crate::math::DevicePixelRatio,
) -> std::sync::Arc<crate::text::block::ParagraphLayout> {
    use crate::text::block::{ParagraphContentKey, layout_paragraph};
    let font_stack_version = text_context.font_stack_version();
    let key = ParagraphContentKey::new(paragraph, font_stack_version, width, style, scale);
    if let Some(hit) = text_cache.get_paragraph(&key) {
        report.reused += 1;
        return hit;
    }
    let (layout, hit) = layout_paragraph(text_context, paragraph, width, style, scale);
    if hit {
        report.reused += 1;
    } else {
        report.shaped += 1;
    }
    let layout = std::sync::Arc::new(layout);
    text_cache.insert_paragraph(&layout);
    layout
}

fn build_full_block(
    text_context: &mut crate::text::context::TextContext,
    text_cache: &mut crate::text::cache::TextCache,
    report: &mut TextPassReport,
    content: &crate::text::TextContent,
    style: &crate::text::ResolvedTextStyle,
    content_width: crate::math::LogicalPx,
    font_stack_version: u32,
    scale: crate::math::DevicePixelRatio,
    whole: Option<std::sync::Arc<crate::text::shape::ShapedText>>,
) -> std::sync::Arc<crate::text::block::TextBlock> {
    use crate::text::block::{BlockBuilder, paragraph_contents};
    let paragraphs = paragraph_contents(content);
    let auto_width = content_width <= crate::math::LogicalPx::ZERO;
    let mut width = content_width;
    if auto_width {
        let mut max = crate::math::LogicalPx::ZERO;
        for (paragraph, _) in &paragraphs {
            let (shaped, hit) = text_context.shape_cached(paragraph);
            if hit {
                report.reused += 1;
            } else {
                report.shaped += 1;
            }
            max = max.max(shaped.max_content_size().width);
        }
        width = max;
    }
    let mut builder = BlockBuilder::new(
        content.text.clone(),
        width,
        style.alignment,
        font_stack_version,
        empty_line_height(style),
    );
    builder.break_word(matches!(style.wrap, crate::text::TextWrap::BreakWord));
    builder.diagnostics(block_diagnostics(content));
    for (paragraph, range) in paragraphs {
        let layout = if auto_width {
            let key = crate::text::block::ParagraphContentKey::new(
                &paragraph,
                font_stack_version,
                width,
                style,
                scale,
            );
            text_cache.get_paragraph(&key).unwrap_or_else(|| {
                let (layout, _hit) = crate::text::block::layout_paragraph(
                    text_context,
                    &paragraph,
                    width,
                    style,
                    scale,
                );
                let layout = std::sync::Arc::new(layout);
                text_cache.insert_paragraph(&layout);
                layout
            })
        } else {
            paragraph_layout_for(
                text_context,
                text_cache,
                report,
                &paragraph,
                style,
                width,
                scale,
            )
        };
        builder.push(layout, range, None);
    }
    if let Some(shaped) = whole {
        builder.whole(shaped);
    }
    builder.finish()
}

fn build_incremental_block(
    text_context: &mut crate::text::context::TextContext,
    text_cache: &mut crate::text::cache::TextCache,
    report: &mut TextPassReport,
    old: &std::sync::Arc<crate::text::block::TextBlock>,
    content: &crate::text::TextContent,
    style: &crate::text::ResolvedTextStyle,
    edit: core::ops::Range<usize>,
    width: crate::math::LogicalPx,
    font_stack_version: u32,
    scale: crate::math::DevicePixelRatio,
) -> Option<std::sync::Arc<crate::text::block::TextBlock>> {
    use crate::text::block::{BlockBuilder, paragraph_content, split_paragraph_ranges};
    if old.is_fallback_whole() || old.laid_width() != width {
        return None;
    }
    let old_text = old.text();
    let new_text = content.text.as_str();
    let old_len = old_text.len();
    let start = edit.start.min(old_len);
    let end = edit.end.clamp(start, old_len);
    let new_len = new_text.len();
    let inserted_len = new_len.checked_add(end - start)?.checked_sub(old_len)?;
    let inserted_end = start.checked_add(inserted_len)?;
    if inserted_end > new_len {
        return None;
    }
    if old_text.get(..start)? != new_text.get(..start)?
        || old_text.get(end..)? != new_text.get(inserted_end..)?
    {
        return None;
    }
    let inserted = new_text.get(start..inserted_end)?;
    let old_affected = old.edit_affects_paragraphs(start..end, inserted);
    let old_count = old.paragraph_count();
    let prefix = old_affected.start;
    if prefix >= old_count || old_affected.end > old_count {
        return None;
    }
    let suffix = old_count - old_affected.end;
    let delta = inserted_len as isize - (end - start) as isize;
    let old_ranges: SmallVec<[core::ops::Range<usize>; 1]> = (0..old_count)
        .filter_map(|index| old.paragraph_bytes(index))
        .collect();
    let middle_start = old_ranges[prefix].start;
    let middle_end_old = old_ranges[old_affected.end - 1].end;
    let middle_end_new = (middle_end_old as isize).checked_add(delta)?;
    if middle_end_new < middle_start as isize {
        return None;
    }
    let middle_end_new = usize::try_from(middle_end_new).ok()?;
    let middle_text = new_text.get(middle_start..middle_end_new)?;
    let mut middle: SmallVec<[core::ops::Range<usize>; 1]> = split_paragraph_ranges(middle_text)
        .into_iter()
        .map(|range| range.start + middle_start..range.end + middle_start)
        .collect();
    if suffix > 0 && middle.last().is_some_and(|range| range.is_empty()) {
        middle.pop();
    }
    if middle.is_empty() {
        return None;
    }
    let mut ranges: SmallVec<[core::ops::Range<usize>; 1]> =
        SmallVec::with_capacity(prefix + middle.len() + suffix);
    ranges.extend(old_ranges[..prefix].iter().cloned());
    ranges.extend(middle.iter().cloned());
    for offset in 0..suffix {
        let old_range = &old_ranges[old_affected.end + offset];
        let start = (old_range.start as isize).checked_add(delta)?;
        let end = (old_range.end as isize).checked_add(delta)?;
        ranges.push(usize::try_from(start).ok()?..usize::try_from(end).ok()?);
    }
    let prefix = old_affected.start;
    let middle_end = prefix + middle.len();
    let suffix = old_count - old_affected.end;
    let reuse_paints = content.runs().is_empty();
    let mut builder = BlockBuilder::new(
        content.text.clone(),
        width,
        style.alignment,
        font_stack_version,
        empty_line_height(style),
    );
    builder.break_word(matches!(style.wrap, crate::text::TextWrap::BreakWord));
    builder.diagnostics(block_diagnostics(content));
    builder.pages(old.pages().iter().cloned().collect());
    for paragraph_index in 0..prefix {
        builder.push(
            std::sync::Arc::clone(&old.layouts()[paragraph_index]),
            ranges[paragraph_index].clone(),
            old.paint_states()[paragraph_index].clone(),
        );
    }
    for range in ranges.iter().take(middle_end).skip(prefix) {
        let paragraph = paragraph_content(new_text, content, range);
        let layout = paragraph_layout_for(
            text_context,
            text_cache,
            report,
            &paragraph,
            style,
            width,
            scale,
        );
        builder.push(layout, range.clone(), None);
    }
    for offset in 0..suffix {
        let old_index = old_affected.end + offset;
        let new_index = middle_end + offset;
        builder.push(
            std::sync::Arc::clone(&old.layouts()[old_index]),
            ranges[new_index].clone(),
            if reuse_paints {
                old.paint_states()[old_index].clone()
            } else {
                None
            },
        );
    }
    Some(builder.finish())
}

fn try_update_block_in_place(
    text_context: &mut crate::text::context::TextContext,
    text_cache: &mut crate::text::cache::TextCache,
    report: &mut TextPassReport,
    block_arc: &mut std::sync::Arc<crate::text::block::TextBlock>,
    content: &crate::text::TextContent,
    style: &crate::text::ResolvedTextStyle,
    edit: core::ops::Range<usize>,
    width: crate::math::LogicalPx,
    scale: crate::math::DevicePixelRatio,
) -> Option<usize> {
    use crate::text::block::{paragraph_content, split_paragraph_ranges};
    let block = std::sync::Arc::get_mut(block_arc)?;
    if block.is_fallback_whole() || block.laid_width() != width || !block.diagnostics_are_empty() {
        return None;
    }
    let old_text = block.text();
    let new_text = content.text.as_str();
    let old_len = old_text.len();
    let start = edit.start.min(old_len);
    let end = edit.end.clamp(start, old_len);
    let new_len = new_text.len();
    let inserted_len = new_len.checked_add(end - start)?.checked_sub(old_len)?;
    let inserted_end = start.checked_add(inserted_len)?;
    if inserted_end > new_len {
        return None;
    }
    if old_text.get(..start) != new_text.get(..start)
        || old_text.get(end..) != new_text.get(inserted_end..)
    {
        return None;
    }
    let inserted = new_text.get(start..inserted_end)?;
    let old_affected = block.edit_affects_paragraphs(start..end, inserted);
    if old_affected.len() != 1 {
        return None;
    }
    let index = old_affected.start;
    let old_count = block.paragraph_count();
    let delta = inserted_len as isize - (end - start) as isize;
    let old_range = block.paragraph_bytes(index)?;
    let middle_end_new = usize::try_from((old_range.end as isize).checked_add(delta)?).ok()?;
    let slice = new_text.get(old_range.start..middle_end_new)?;
    let mut middle = split_paragraph_ranges(slice);
    if index + 1 < old_count && middle.last().is_some_and(|range| range.is_empty()) {
        middle.pop();
    }
    if middle.len() != 1 {
        return None;
    }
    let new_range = old_range.start + middle[0].start..old_range.start + middle[0].end;
    let paragraph = paragraph_content(new_text, content, &new_range);
    let layout = paragraph_layout_for(
        text_context,
        text_cache,
        report,
        &paragraph,
        style,
        width,
        scale,
    );
    if !layout.diagnostics().is_empty() {
        return None;
    }
    block
        .apply_single_paragraph_edit(index, layout, new_range, content.text.clone())
        .then_some(index)
}

fn note_quad_page(
    glyph_atlas: &crate::text::atlas::GlyphAtlasPages,
    pages: &mut SmallVec<[crate::text::atlas::GlyphPageRef; 2]>,
    quad: &crate::paint::primitive::GlyphQuad,
) {
    use crate::{paint::atlas::AtlasKind, text::atlas::GlyphPageRef};
    if quad.is_blank() {
        return;
    }
    let atlas = if quad.is_color() {
        AtlasKind::ColorGlyph
    } else {
        AtlasKind::Glyph
    };
    let page = u16::from(quad.page);
    if pages
        .iter()
        .any(|existing| existing.atlas == atlas && existing.page == page)
    {
        return;
    }
    if let Some(epoch) = glyph_atlas.page_epoch_of(atlas, page) {
        pages.push(GlyphPageRef { atlas, page, epoch });
    }
}

fn glyph_pages_of_block(
    glyph_atlas: &crate::text::atlas::GlyphAtlasPages,
    block: &crate::text::block::TextBlock,
) -> SmallVec<[crate::text::atlas::GlyphPageRef; 2]> {
    let mut pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]> = SmallVec::new();
    if let Some((_, runs)) = block.whole_painted() {
        for run in runs {
            for quad in run.quads.iter() {
                note_quad_page(glyph_atlas, &mut pages, quad);
            }
        }
        return pages;
    }
    for paragraph_index in 0..block.paragraph_count() {
        let Some(paint) = block.paint(paragraph_index) else {
            continue;
        };
        for run in &paint.runs {
            for quad in run.quads.iter() {
                note_quad_page(glyph_atlas, &mut pages, quad);
            }
        }
    }
    pages
}

pub(crate) fn layout_text(
    app: &mut App,
    window: WindowId,
) -> Option<Result<TextLayoutReport, EngineError>> {
    let App {
        window_set,
        text_runtime,
        ..
    } = app;
    let windows = &mut window_set.windows;
    let TextRuntime {
        text,
        raster,
        text_cache,
        glyph_atlas,
        text_layout_scratch,
        text_budget_frames,
        ..
    } = text_runtime;
    let window_id = window;
    let scale = windows.get(&window_id)?.scale();
    let font_stack_version = text.font_stack_version();
    let mut report = TextLayoutReport::default();
    let mut budget = if *text_budget_frames > 0 {
        *text_budget_frames -= 1;
        crate::text::atlas::RasterBudget::first_frame()
    } else {
        crate::text::atlas::RasterBudget::steady()
    };
    glyph_atlas.begin_pass();
    {
        let window = windows.get_mut(&window_id)?;
        window
            .tree_mut()
            .take_text_layout_dirty(text_layout_scratch);
    }
    if text_layout_scratch.is_empty() {
        let _ = glyph_atlas.note_soft_fail(0, 0);
        return Some(Ok(report));
    }

    report.rasterized = 0;
    report.tiles_reused = 0;
    report.atlas_rebuilds = 0;
    report.atlas_evictions = 0;
    report.skipped_glyphs = 0;
    report.skipped_color_glyphs = 0;
    let generation = glyph_atlas.atlas_epoch();
    let color_generation = glyph_atlas.color_atlas_epoch();
    let mut laid = 0usize;
    let mut reused = 0usize;
    report.deferred_glyphs = 0;
    let window = windows.get_mut(&window_id)?;
    let tree = window.tree_mut();
    let mut index = 0usize;
    while index < text_layout_scratch.len() {
        let node = text_layout_scratch[index];
        index += 1;
        let Some(width) = tree.text_layout_width(node) else {
            continue;
        };
        let Some(content) = tree.text_content(node).cloned() else {
            continue;
        };
        let content_style = tree.effective_text_style(node, &content.style);
        let content_resolved = content_style.resolved();
        let mut block_content = content.clone();
        block_content.style = content_style.clone();
        let style = crate::text::ResolvedTextStyle::new(&content_style, content.runs());

        let placeholder = tree.editable(node).and_then(|editable| {
            let (content, shaped) = editable.placeholder_layout()?;
            (!editable.placeholder_line_fresh(generation, width)).then_some((content, shaped))
        });
        if let Some((placeholder, placeholder_shaped)) = placeholder {
            let placeholder_style =
                crate::text::ResolvedTextStyle::new(&placeholder.style, placeholder.runs());
            let placeholder_layout =
                std::sync::Arc::new(placeholder_shaped.layout(width, placeholder_style.alignment));
            let placeholder_ellipsis = text.ellipsis_for(&placeholder_style);
            let mut ctx = crate::text::shape::RasterCtx {
                raster,
                glyph_atlas,
                generation,
                scale,
            };
            let mut resolved = match placeholder_layout.resolve(&mut ctx) {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let mut placeholder_budget = crate::text::atlas::RasterBudget::unlimited();
            loop {
                let fill = match placeholder_layout.raster_fill(
                    &mut ctx,
                    &mut resolved,
                    &mut placeholder_budget,
                ) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(error)),
                };
                if fill.deferred == 0 {
                    break;
                }
            }
            let emitted = match placeholder_layout.emit(
                &mut ctx,
                &resolved,
                &placeholder_style,
                width,
                placeholder_ellipsis.as_deref(),
            ) {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let stats = ctx.glyph_atlas.take_stats();
            report.rasterized += stats.rasters;
            report.tiles_reused += stats.hits;
            report.atlas_rebuilds += stats.rebuilds;
            report.atlas_evictions += stats.evictions;
            let mut diagnostics = placeholder_layout.diagnostics.clone();
            diagnostics.extend(resolved.take_diagnostics());
            text.push_diagnostics(diagnostics);
            if stats.skipped > 0 || stats.skipped_color > 0 {
                report.skipped_glyphs += stats.skipped;
                report.skipped_color_glyphs += stats.skipped_color;
                tree.mark_text_layout_dirty(node);
            } else if let Some(editable) = tree.editable_mut(node) {
                editable.set_placeholder_line(std::rc::Rc::new(emitted.line), width);
            }
        }

        let Some(mut block) = tree.text_slot(node).and_then(|slot| slot.block.clone()) else {
            continue;
        };
        let editable = tree.editable(node).is_some();
        if block.laid_width().value().to_bits() != width.value().to_bits() {
            let mut shape_report = TextPassReport::default();
            let whole_shaped = block
                .is_fallback_whole()
                .then(|| tree.text_slot(node).and_then(|slot| slot.shaped.clone()))
                .flatten();
            let rebuilt = build_full_block(
                text,
                text_cache,
                &mut shape_report,
                &block_content,
                &style,
                width,
                font_stack_version,
                scale,
                whole_shaped,
            );
            tree.set_text_block(node, std::sync::Arc::clone(&rebuilt));
            tree.refresh_text_measure(node, &rebuilt);
            block = rebuilt;
        }
        let Some(slot_layout_key) = tree.text_slot(node).map(|slot| slot.layout_key().shape())
        else {
            continue;
        };
        let layout_key = LayoutKey::new(slot_layout_key, width, &content_resolved);
        let up_to_date = tree.text_slot(node).is_some_and(|slot| {
            slot.laid()
                && slot.layout_key() == &layout_key
                && slot.laid_width_bits() == width.value().to_bits()
                && slot.generation() == generation
                && slot.color_generation() == color_generation
                && !slot.raster_pending()
        });
        if up_to_date {
            reused += 1;
            continue;
        }
        let text_layout_key = TextLayoutKey::new(layout_key, scale, content_resolved.size, 0);
        let cached = if editable {
            None
        } else {
            text_cache
                .get(&text_layout_key)
                .filter(|cached| cached.live_in(glyph_atlas))
        };
        if let Some(cached) = cached {
            report.tiles_reused += cached.glyph_count();
            if let Some(slot) = tree.text_slot_mut(node) {
                slot.reload_laid_block(
                    std::sync::Arc::clone(&cached.block),
                    std::sync::Arc::new(layout_key),
                    std::sync::Arc::new(style),
                    width,
                    generation,
                    color_generation,
                );
            }
            tree.mark_paint(node);
            reused += 1;
            continue;
        }

        if editable && !block.is_fallback_whole() {
            drop(block);
            let Some(mut block_arc) = tree.text_slot_mut(node).and_then(|slot| slot.block.take())
            else {
                continue;
            };
            let Some(block_mut) = std::sync::Arc::get_mut(&mut block_arc) else {
                if let Some(slot) = tree.text_slot_mut(node) {
                    slot.block = Some(block_arc);
                }
                tree.mark_text_layout_dirty(node);
                continue;
            };
            let paints_live = block_mut.paints_are_live(generation, color_generation);
            let paragraph_count = block_mut.paragraph_count();
            let mut diagnostics = block_mut.diagnostics().to_vec();
            let mut pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]> =
                block_mut.pages().iter().cloned().collect();
            let mut pending_any = false;
            for paragraph_index in 0..paragraph_count {
                if paints_live && block_mut.paint(paragraph_index).is_some() {
                    continue;
                }
                let paragraph = block_mut.paragraphs()[paragraph_index].clone();
                let layout = std::sync::Arc::clone(block_mut.layouts()[paragraph_index].layout());
                let mut ctx = crate::text::shape::RasterCtx {
                    raster,
                    glyph_atlas,
                    generation,
                    scale,
                };
                let mut resolved = match layout.resolve(&mut ctx) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(error)),
                };
                let fill = match layout.raster_fill(&mut ctx, &mut resolved, &mut budget) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(error)),
                };
                let stats = ctx.glyph_atlas.take_stats();
                report.rasterized += stats.rasters;
                report.tiles_reused += stats.hits;
                report.atlas_rebuilds += stats.rebuilds;
                report.atlas_evictions += stats.evictions;
                report.skipped_glyphs += stats.skipped;
                report.skipped_color_glyphs += stats.skipped_color;
                if resolved.has_pending() {
                    report.deferred_glyphs += resolved.pending_len();
                    pending_any = true;
                    if fill.failed > 0 {
                        diagnostics.push(TextDiagnostic::AtlasFull {
                            skipped: report.skipped_glyphs + report.skipped_color_glyphs,
                        });
                    }
                }
                diagnostics.extend(resolved.take_diagnostics());
                let Some(runs) = layout.emit_runs(&resolved, &style, width, false) else {
                    return Some(Err(EngineError::TextShape {
                        node,
                        detail: smol_str::SmolStr::new_static(
                            "paragraph emit rejected by overflow handling",
                        ),
                    }));
                };
                let mut headers: SmallVec<[crate::text::RunHeader; 1]> = SmallVec::new();
                let mut run_iter = runs.into_iter();
                for line in &layout.lines {
                    for item in &line.items {
                        let crate::text::shape::LayoutItem::GlyphRun(run) = item else {
                            continue;
                        };
                        let Some(quads) = run_iter.next() else {
                            break;
                        };
                        let color = style.explicit_run_color(
                            &(paragraph.text.start + run.text_range.start
                                ..paragraph.text.start + run.text_range.end),
                        );
                        headers.push(crate::text::RunHeader::new(color, quads));
                    }
                }
                for header in &headers {
                    for quad in header.quads.iter() {
                        note_quad_page(glyph_atlas, &mut pages, quad);
                    }
                }
                block_mut.set_paragraph_paint(
                    paragraph_index,
                    crate::text::block::ParagraphPaint::new(headers, generation, color_generation),
                );
            }
            text.push_diagnostics(diagnostics);
            if pending_any {
                block_mut.mark_paints_incomplete();
                block_mut.clear_pages();
                if let Some(slot) = tree.text_slot_mut(node) {
                    slot.mark_raster_pending(
                        block_arc,
                        std::sync::Arc::new(layout_key),
                        std::sync::Arc::new(style),
                        width,
                        generation,
                        color_generation,
                    );
                }
                tree.mark_text_layout_dirty(node);
                tree.mark_paint(node);
                laid += 1;
                continue;
            }
            block_mut.clear_pages();
            for page in pages {
                block_mut.push_page(page);
            }
            if let Some(slot) = tree.text_slot_mut(node) {
                slot.reload_laid_block(
                    block_arc,
                    std::sync::Arc::new(layout_key),
                    std::sync::Arc::new(style),
                    width,
                    generation,
                    color_generation,
                );
            }
            tree.mark_paint(node);
            laid += 1;
            continue;
        }

        let Some(block) = tree.text_slot(node).and_then(|slot| slot.block.clone()) else {
            continue;
        };
        let mut diagnostics = block.diagnostics().to_vec();
        if block.is_fallback_whole() {
            let Some(shaped) = tree.text_slot(node).and_then(|slot| slot.shaped.clone()) else {
                continue;
            };
            let layout = std::sync::Arc::new(shaped.layout(width, content_resolved.alignment));
            let ellipsis = text.ellipsis_for(&content_resolved);
            let mut ctx = crate::text::shape::RasterCtx {
                raster,
                glyph_atlas,
                generation,
                scale,
            };
            let mut resolved = match layout.resolve(&mut ctx) {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let fill = match layout.raster_fill(&mut ctx, &mut resolved, &mut budget) {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let stats = ctx.glyph_atlas.take_stats();
            report.rasterized += stats.rasters;
            report.tiles_reused += stats.hits;
            report.atlas_rebuilds += stats.rebuilds;
            report.atlas_evictions += stats.evictions;
            report.skipped_glyphs += stats.skipped;
            report.skipped_color_glyphs += stats.skipped_color;
            if resolved.has_pending() {
                report.deferred_glyphs += resolved.pending_len();
                diagnostics.extend(resolved.take_diagnostics());
                if fill.failed > 0 {
                    diagnostics.push(TextDiagnostic::AtlasFull {
                        skipped: report.skipped_glyphs + report.skipped_color_glyphs,
                    });
                }
                text.push_diagnostics(diagnostics);
                let placeholder =
                    match layout.emit(&mut ctx, &resolved, &style, width, ellipsis.as_deref()) {
                        Ok(value) => value,
                        Err(error) => return Some(Err(error)),
                    };
                let runs =
                    crate::text::shape::run_headers(&placeholder.layout, &placeholder.runs, &style);
                let block = block.with_whole_paint(placeholder.layout, runs);
                if let Some(slot) = tree.text_slot_mut(node) {
                    slot.mark_raster_pending(
                        block,
                        std::sync::Arc::new(layout_key),
                        std::sync::Arc::new(style),
                        width,
                        generation,
                        color_generation,
                    );
                }
                tree.mark_text_layout_dirty(node);
                tree.mark_paint(node);
                laid += 1;
                continue;
            }
            let mut emitted_diagnostics = layout.diagnostics.clone();
            emitted_diagnostics.extend(resolved.take_diagnostics());
            diagnostics.extend(emitted_diagnostics);
            text.push_diagnostics(diagnostics);
            let may_ellipsize = ellipsis.as_ref().is_some_and(|value| !value.is_empty());
            let emitted = match layout.emit(&mut ctx, &resolved, &style, width, ellipsis.as_deref())
            {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let runs = crate::text::shape::run_headers(&emitted.layout, &emitted.runs, &style);
            let block = block.with_whole_paint(emitted.layout, runs);
            let pages = glyph_pages_of_block(glyph_atlas, &block);
            let cached = std::sync::Arc::new(crate::text::cache::TextLayout {
                block: std::sync::Arc::clone(&block),
                pages,
                atlas_epoch: glyph_atlas.atlas_epoch(),
                color_atlas_epoch: glyph_atlas.color_atlas_epoch(),
            });
            let _ = may_ellipsize;
            if !editable {
                text_cache.insert(text_layout_key, std::sync::Arc::clone(&cached));
            }
            if let Some(slot) = tree.text_slot_mut(node) {
                slot.reload_laid_block(
                    block,
                    std::sync::Arc::new(layout_key),
                    std::sync::Arc::new(style),
                    width,
                    generation,
                    color_generation,
                );
            }
            tree.mark_paint(node);
            laid += 1;
            continue;
        }

        let carried = block.paint_states().iter().all(|paint| {
            paint
                .as_ref()
                .is_some_and(|paint| paint.live_in(generation, color_generation))
        });
        let mut pages: SmallVec<[crate::text::atlas::GlyphPageRef; 2]> = if carried {
            block.pages().iter().cloned().collect()
        } else {
            SmallVec::new()
        };
        let mut paints: SmallVec<[Option<crate::text::block::ParagraphPaint>; 1]> = if carried {
            block.paint_states().iter().cloned().collect()
        } else {
            let mut paints: SmallVec<[Option<crate::text::block::ParagraphPaint>; 1]> =
                SmallVec::new();
            paints.resize_with(block.paragraph_count(), || None);
            paints
        };
        let mut pending_any = false;
        for paragraph_index in 0..block.paragraph_count() {
            if paints[paragraph_index].is_some() {
                continue;
            }
            let paragraph = block.paragraphs()[paragraph_index].clone();
            let layout = block.layouts()[paragraph_index].layout();
            let mut ctx = crate::text::shape::RasterCtx {
                raster,
                glyph_atlas,
                generation,
                scale,
            };
            let mut resolved = match layout.resolve(&mut ctx) {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let fill = match layout.raster_fill(&mut ctx, &mut resolved, &mut budget) {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let stats = ctx.glyph_atlas.take_stats();
            report.rasterized += stats.rasters;
            report.tiles_reused += stats.hits;
            report.atlas_rebuilds += stats.rebuilds;
            report.atlas_evictions += stats.evictions;
            report.skipped_glyphs += stats.skipped;
            report.skipped_color_glyphs += stats.skipped_color;
            if resolved.has_pending() {
                report.deferred_glyphs += resolved.pending_len();
                pending_any = true;
                if fill.failed > 0 {
                    diagnostics.push(TextDiagnostic::AtlasFull {
                        skipped: report.skipped_glyphs + report.skipped_color_glyphs,
                    });
                }
            }
            diagnostics.extend(resolved.take_diagnostics());
            let may_contain_ellipsis = false;
            let Some(runs) = layout.emit_runs(&resolved, &style, width, may_contain_ellipsis)
            else {
                return Some(Err(EngineError::TextShape {
                    node,
                    detail: smol_str::SmolStr::new_static(
                        "paragraph emit rejected by overflow handling",
                    ),
                }));
            };
            let mut headers: SmallVec<[crate::text::RunHeader; 1]> = SmallVec::new();
            let mut run_iter = runs.into_iter();
            for line in &layout.lines {
                for item in &line.items {
                    let crate::text::shape::LayoutItem::GlyphRun(run) = item else {
                        continue;
                    };
                    let Some(quads) = run_iter.next() else {
                        break;
                    };
                    let color = style.explicit_run_color(
                        &(paragraph.text.start + run.text_range.start
                            ..paragraph.text.start + run.text_range.end),
                    );
                    headers.push(crate::text::RunHeader::new(color, quads));
                }
            }
            for header in &headers {
                for quad in header.quads.iter() {
                    note_quad_page(glyph_atlas, &mut pages, quad);
                }
            }
            paints[paragraph_index] = Some(crate::text::block::ParagraphPaint::new(
                headers,
                generation,
                color_generation,
            ));
        }
        if pending_any {
            text.push_diagnostics(diagnostics);
            for paint in paints.iter_mut().flatten() {
                paint.mark_incomplete();
            }
            let laid_block = block.with_paints(paints, pages);
            if let Some(slot) = tree.text_slot_mut(node) {
                slot.mark_raster_pending(
                    laid_block,
                    std::sync::Arc::new(layout_key),
                    std::sync::Arc::new(style),
                    width,
                    generation,
                    color_generation,
                );
            }
            tree.mark_text_layout_dirty(node);
            tree.mark_paint(node);
            laid += 1;
            continue;
        }
        text.push_diagnostics(diagnostics);
        let block = block.with_paints(paints, pages);
        let cached = std::sync::Arc::new(crate::text::cache::TextLayout {
            block: std::sync::Arc::clone(&block),
            pages: block.pages().iter().cloned().collect(),
            atlas_epoch: glyph_atlas.atlas_epoch(),
            color_atlas_epoch: glyph_atlas.color_atlas_epoch(),
        });
        text_cache.insert(text_layout_key, std::sync::Arc::clone(&cached));
        if let Some(slot) = tree.text_slot_mut(node) {
            slot.reload_laid_block(
                block,
                std::sync::Arc::new(layout_key),
                std::sync::Arc::new(style),
                width,
                generation,
                color_generation,
            );
        }
        tree.mark_paint(node);
        laid += 1;
    }
    report.laid = laid;
    report.reused = reused;
    report.reruns = 0;
    if let Err(error) =
        glyph_atlas.note_soft_fail(report.skipped_glyphs, report.skipped_color_glyphs)
    {
        return Some(Err(error));
    }
    Some(Ok(report))
}

pub(crate) fn with_editable_parley<R>(
    app: &mut App,
    window: WindowId,
    node: crate::node::id::NodeId,
    body: impl FnOnce(
        &crate::text_edit::EditableText,
        &parley::Layout<crate::paint::color::ColorBrush>,
    ) -> R,
) -> Result<R, EngineError> {
    let App {
        window_set,
        text_runtime,
        ..
    } = app;
    let target = window_set
        .windows
        .get_mut(&window)
        .ok_or(EngineError::UnknownWindow { window })?;
    let tree = target.tree_mut();
    let mut content = tree
        .text_content(node)
        .ok_or(EngineError::StaleNode { node })?
        .clone();
    content.style = tree.effective_text_style(node, &content.style);
    let width = tree
        .text_layout_width(node)
        .ok_or_else(|| EngineError::TextEditLayout {
            node,
            detail: smol_str::SmolStr::new_static("not laid out yet"),
        })?;
    let alignment = tree
        .text_slot(node)
        .ok_or_else(|| EngineError::TextEditLayout {
            node,
            detail: smol_str::SmolStr::new_static("not laid out yet"),
        })?
        .explicit_style()
        .alignment;
    let editable = tree
        .editable(node)
        .ok_or(EngineError::TextEditNotAvailable { node })?;
    let (shaped, _hit) = text_runtime.text.shape_cached(&content);
    shaped
        .with_broken_layout(width, alignment, |layout| body(editable, layout))
        .ok_or_else(|| EngineError::TextEditLayout {
            node,
            detail: smol_str::SmolStr::new_static("editable text has no parley layout"),
        })
}

#[must_use]
pub(crate) fn font_stack(app: &App) -> &FontStack {
    app.text_runtime.text.font_stack()
}

#[must_use]
pub(crate) fn font_stack_version(app: &App) -> u32 {
    app.text_runtime.text.font_stack_version()
}

#[must_use]
pub(crate) fn text_diagnostics(app: &App) -> &[TextDiagnostic] {
    app.text_runtime.text.diagnostics()
}

pub(crate) fn font_stack_status(app: &mut App) -> FontStackStatus {
    app.text_runtime.text.font_stack_status()
}

pub(crate) fn set_font_stack(app: &mut App, stack: FontStack) -> u32 {
    let version = app.text_runtime.text.set_font_stack(stack);
    app.text_runtime.glyph_atlas.clear();
    app.text_runtime
        .raster
        .set_font_epoch(app.text_runtime.text.font_epoch());
    app.invalidate_all_text();
    version
}

pub(crate) fn reload_system_fonts(app: &mut App) -> u32 {
    let version = app.text_runtime.text.reload_system_fonts();
    app.text_runtime.glyph_atlas.clear();
    app.text_runtime
        .raster
        .set_font_epoch(app.text_runtime.text.font_epoch());
    app.invalidate_all_text();
    version
}

fn note_resubmitted_chunks(window: &mut crate::window::Window, count: usize) {
    #[cfg(feature = "perf-probe")]
    window.note_resubmitted_chunks(count);
    #[cfg(not(feature = "perf-probe"))]
    let _ = (window, count);
}

pub(crate) fn repaint_text_if_atlas_changed(app: &mut App) {
    let atlas_epoch = app.text_runtime.glyph_atlas.atlas_epoch();
    let color_atlas_epoch = app.text_runtime.glyph_atlas.color_atlas_epoch();
    if atlas_epoch == app.text_runtime.atlas_epoch_seen
        && color_atlas_epoch == app.text_runtime.color_atlas_epoch_seen
    {
        return;
    }
    app.text_runtime.atlas_epoch_seen = atlas_epoch;
    app.text_runtime.color_atlas_epoch_seen = color_atlas_epoch;
    let mut fanout = 0usize;
    for window in app.window_set.windows.values_mut() {
        let resubmitted = {
            let tree = window.tree_mut();
            let resubmitted = tree.invalidate_text_generations();
            tree.mark_canvas_nodes_paint();
            resubmitted
        };
        fanout += resubmitted;
        note_resubmitted_chunks(window, resubmitted);
    }
    app.text_runtime.atlas_fanout = fanout;
    if fanout > 0 {
        app.text_runtime.text_budget_frames =
            crate::text::atlas::RasterBudget::DPR_SWITCH_FRAMES as u8;
    }
    #[cfg(any(test, feature = "perf-probe"))]
    app.text_runtime.glyph_atlas.note_fanout(fanout);
}

pub(crate) fn invalidate_all_text(app: &mut App) {
    app.text_runtime.text_cache.clear();
    let ids: SmallVec<[WindowId; 4]> = app.window_set.windows.keys().copied().collect();
    for id in ids {
        let Some(window) = app.window_set.windows.get_mut(&id) else {
            continue;
        };
        let tree = window.tree_mut();
        let mut nodes: Vec<crate::node::id::NodeId> = Vec::new();
        tree.for_each_dfs(|node| {
            if tree.text_content(node).is_some() {
                nodes.push(node);
            }
        });
        for node in nodes {
            tree.invalidate_text_layout(node);
        }
        tree.mark_all_text_dirty();
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use crate::{
        app::App,
        error::EngineError,
        math::px,
        node::{builder::NodeBuilder, id::NodeId},
        paint::{atlas::AtlasKind, primitive::Primitive},
        text::{
            InlineAlign, InlineBoxSpec, TextContent, TextDiagnostic, TextOverflow, TextRun,
            TextStylePatch, atlas::ATLAS_FULL_ESCALATION_FRAMES,
        },
        window::{WindowId, WindowOptions},
    };

    fn run_quads(
        tree: &crate::node::tree::NodeTree,
        node: NodeId,
    ) -> Vec<&crate::paint::primitive::GlyphQuad> {
        let block = tree.text_block(node).expect("文本模型");
        let mut quads = Vec::new();
        if let Some((_, runs)) = block.whole_painted() {
            for run in runs {
                quads.extend(run.quads.iter());
            }
            return quads;
        }
        for index in 0..block.paragraph_count() {
            if let Some(paint) = block.paint(index) {
                for run in &paint.runs {
                    quads.extend(run.quads.iter());
                }
            }
        }
        quads
    }

    fn new_app() -> (tokio::runtime::Runtime, App) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("current-thread runtime");
        let app = App::new(rt.handle().clone());
        (rt, app)
    }

    fn text_style(width: Option<f32>) -> crate::paint::style::Style {
        let mut style = crate::paint::style::Style::default();
        style.align_self(taffy::style::AlignSelf::START);
        if let Some(width) = width {
            style.width(taffy::style::Dimension::length(width));
        }
        style
    }

    fn text_app(
        text: &str,
        width: Option<f32>,
    ) -> (tokio::runtime::Runtime, App, WindowId, NodeId) {
        let (rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let w = app.window_mut(window).expect("窗口存在");
        let root = w.tree().root();
        let node = NodeBuilder::text(text, TextStylePatch::new(px(16.0)))
            .style(text_style(width))
            .build(w.tree_mut(), root)
            .expect("挂载成功");
        (rt, app, window, node)
    }

    #[test]
    fn atlas_frame_boundary_hook_advances_the_single_frame_serial() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let serial = app.text_runtime.glyph_atlas.frame_serial();
        let _ = app.frame(window);
        assert_eq!(app.text_runtime.glyph_atlas.frame_serial(), serial + 1);
        assert_eq!(app.text_runtime.atlas_boundary.frame, serial + 1);
    }

    fn frame_text(app: &mut App, window: WindowId) -> crate::text::TextLayoutReport {
        app.refresh_text(window)
            .expect("窗口存在")
            .expect("shape 不报错");
        app.window_mut(window)
            .expect("窗口存在")
            .compute_layout()
            .expect("布局不报错");
        app.layout_text(window)
            .expect("窗口存在")
            .expect("layout_text 不报错")
    }

    fn constrain_glyph_atlas(app: &mut App) {
        app.force_glyph_atlas_extents_for_test(32, 512, 1);
    }

    #[test]
    fn a_constrained_atlas_reports_skips_and_retries_next_frame() {
        let (_rt, mut app, window, node) =
            text_app("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789", Some(400.0));
        constrain_glyph_atlas(&mut app);

        let first = frame_text(&mut app, window);
        assert!(
            first.rasterized > 0,
            "本帧必须真的光栅（report: {first:?}）"
        );
        assert!(
            first.skipped_glyphs > 0,
            "32² 的页放不下 36 个不同字形（report: {first:?}）"
        );
        assert!(
            first.skipped_glyphs <= first.rasterized,
            "skipped 恒 <= rasterized（report: {first:?}）"
        );
        assert!(
            app.text_diagnostics().iter().any(|diagnostic| matches!(
                diagnostic,
                TextDiagnostic::AtlasFull { skipped } if *skipped > 0
            )),
            "软失败必须可观测（diagnostics: {:?}）",
            app.text_diagnostics()
        );
        {
            let tree = app.window(window).expect("窗口存在").tree();
            assert_eq!(
                tree.text_layout_dirty_len(),
                1,
                "软失败的节点必须重新入下一帧的重排队列"
            );
            assert!(
                tree.text_slot(node).expect("文本槽").raster_pending(),
                "软失败的行必须带「待重排」标记（否则下一帧会直接复用、永不补字形）"
            );
        }

        let retry = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("第二次 pass 还没到升级阈值");
        assert_eq!(
            (retry.laid, retry.reused),
            (1, 0),
            "软失败的行下一帧必须真正重光栅重试（report: {retry:?}）"
        );
        assert!(
            retry.skipped_glyphs > 0,
            "容量没变，重试仍放不下（report: {retry:?}）"
        );

        assert_eq!(ATLAS_FULL_ESCALATION_FRAMES, 3, "阈值是「连续 3 个 pass」");
        let third = app.layout_text(window).expect("窗口存在");
        let error = third.expect_err("连续软失败达到阈值必须升级为错误");
        assert!(
            matches!(
                error,
                EngineError::AtlasExhausted {
                    kind: AtlasKind::Glyph
                }
            ),
            "必须报 AtlasExhausted/Glyph，实际 {error:?}"
        );
        let fourth = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("升级后计数清零，下一个 pass 不得再报错");
        assert!(
            fourth.skipped_glyphs > 0,
            "容量仍未恢复（report: {fourth:?}）"
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_color_glyph_page_uploads_to_every_window_with_a_renderer() {
        use crate::render::AtlasArraySpec;

        let _guard = crate::render::windows::device::gpu_test_lock();
        if crate::text::raster::probe_emoji_font().is_none() {
            eprintln!("skip: no color emoji font available on this device");
            return;
        }
        let (_rt, mut app, first, _node) = text_app("\u{1F30D}", Some(200.0));
        let second = app.create_window(WindowOptions::default());
        for target in [first, second] {
            app.window_mut(target)
                .expect("窗口存在")
                .enable_offscreen_renderer()
                .expect("offscreen renderer");
        }
        frame_text(&mut app, first);
        app.upload_atlas_pages();
        let spec = AtlasArraySpec {
            page: app.text_runtime.glyph_atlas.color_page_extent(),
            layers: 1,
        };
        assert!(
            app.text_runtime.glyph_atlas.color_page_count() > 0,
            "前置：彩色字形页已建立"
        );
        for target in [first, second] {
            assert!(
                app.window(target)
                    .expect("窗口存在")
                    .atlas_page_matches(AtlasKind::ColorGlyph, spec),
                "彩色字形页必须逐窗口入队（不能只记第一个窗口）"
            );
        }
    }

    #[test]
    fn mono_only_text_never_establishes_the_color_glyph_page() {
        let (_rt, mut app, window, _node) = text_app("hello", Some(200.0));
        frame_text(&mut app, window);
        let _ = app.frame(window).expect("窗口存在").expect("帧");
        assert!(
            app.color_glyph_page_pixels().is_none(),
            "单色文本不得分配/上传彩色字形页（零额外 CPU/GPU 常驻）"
        );
        assert_eq!(app.text_runtime.glyph_atlas.color_page_count(), 0);
        assert!(!app.text_runtime.glyph_atlas.has_color_records());
    }

    #[test]
    fn the_color_glyph_page_replicates_tile_edges_into_the_padding() {
        if crate::text::raster::probe_emoji_font().is_none() {
            eprintln!("skip: no color emoji font available on this device");
            return;
        }
        let (_rt, mut app, window, node) = text_app("\u{1F30D}", Some(200.0));
        frame_text(&mut app, window);
        app.upload_atlas_pages();
        let (page, pixels) = app.color_glyph_page_pixels().expect("彩色字形页已建立");
        let glyph = {
            let tree = app.window(window).expect("窗口存在").tree();
            let line = tree.text_line(node).expect("line");
            let scale = line.scale;
            line.glyph_runs()
                .flat_map(|run| run.positioned_glyphs(scale))
                .find(|glyph| glyph.tile.atlas == AtlasKind::ColorGlyph)
                .expect("emoji 必须走彩色图集")
        };
        let page_size = page.0 as usize;
        let pixel = |x: usize, y: usize| -> [u8; 4] {
            let offset = (y * page_size + x) * 4;
            pixels[offset..offset + 4].try_into().expect("4 bytes")
        };
        let origin_x = (glyph.tile.u0 * page.0 as f32).round() as usize;
        let origin_y = (glyph.tile.v0 * page.0 as f32).round() as usize;
        let width = ((glyph.tile.u1 - glyph.tile.u0) * page.0 as f32).round() as usize;
        let height = ((glyph.tile.v1 - glyph.tile.v0) * page.0 as f32).round() as usize;
        assert!(origin_x > 0 && origin_y > 0);
        assert!(origin_x + width < page_size && origin_y + height < page_size);
        let mut opaque_edge = 0usize;
        for row in 0..height {
            let left = pixel(origin_x, origin_y + row);
            assert_eq!(
                pixel(origin_x - 1, origin_y + row),
                left,
                "左 padding 必须复制第 {row} 行的边缘纹素"
            );
            let right = pixel(origin_x + width - 1, origin_y + row);
            assert_eq!(
                pixel(origin_x + width, origin_y + row),
                right,
                "右 padding 必须复制第 {row} 行的边缘纹素"
            );
            opaque_edge += usize::from(left[3] != 0) + usize::from(right[3] != 0);
        }
        for column in 0..width {
            assert_eq!(
                pixel(origin_x + column, origin_y - 1),
                pixel(origin_x + column, origin_y),
                "上 padding 必须复制第 {column} 列的边缘纹素"
            );
            assert_eq!(
                pixel(origin_x + column, origin_y + height),
                pixel(origin_x + column, origin_y + height - 1),
                "下 padding 必须复制第 {column} 列的边缘纹素"
            );
        }
        assert_eq!(
            pixel(origin_x - 1, origin_y - 1),
            pixel(origin_x, origin_y),
            "左上角 padding 必须复制角纹素"
        );
        assert_eq!(
            pixel(origin_x + width, origin_y + height),
            pixel(origin_x + width - 1, origin_y + height - 1),
            "右下角 padding 必须复制角纹素"
        );
        assert!(
            opaque_edge > 0,
            "彩色 tile 至少有一条边缘存在非透明纹素，否则 padding 复制无法被判别"
        );
    }

    #[test]
    fn color_glyph_skips_are_counted_in_the_atlas_full_diagnostic() {
        if crate::text::raster::probe_emoji_font().is_none() {
            eprintln!("skip: no color emoji font available on this device");
            return;
        }
        let (_rt, mut app, window, _node) = text_app("\u{1F30D}\u{1F468}", Some(200.0));
        app.force_glyph_atlas_extents_for_test(512, 32, 1);
        let report = frame_text(&mut app, window);
        assert!(
            report.skipped_color_glyphs > 0,
            "彩色页占满后必须统计彩色跳过（实测 {}）",
            report.skipped_color_glyphs
        );
        let diagnostics = super::text_diagnostics(&app);
        let skipped = diagnostics
            .iter()
            .find_map(|diagnostic| match diagnostic {
                TextDiagnostic::AtlasFull { skipped } => Some(*skipped),
                _ => None,
            })
            .expect("彩色跳过必须产生 AtlasFull 诊断");
        assert!(
            skipped >= report.skipped_color_glyphs,
            "诊断计数必须包含彩色跳过（诊断 {skipped}，彩色跳过 {}）",
            report.skipped_color_glyphs
        );
    }

    #[test]
    fn mono_text_after_font_reload_keeps_the_color_page_unestablished() {
        let (_rt, mut app, window, _node) = text_app("hello", Some(200.0));
        frame_text(&mut app, window);
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        assert!(
            app.color_glyph_page_pixels().is_none(),
            "首帧：单色文本不得建立彩色页"
        );
        app.reload_system_fonts();
        let _ = app
            .frame(window)
            .expect("窗口存在")
            .expect("字体刷新后的帧");
        assert!(
            app.color_glyph_page_pixels().is_none(),
            "reload_system_fonts 的 clear() 不得让单色文本建立彩色页"
        );
    }

    #[test]
    fn color_emoji_glyphs_use_the_color_atlas_and_mono_glyphs_stay_in_r8() {
        let Some(_emoji_font) = crate::text::raster::probe_emoji_font() else {
            eprintln!("skip: no color emoji font available on this device");
            return;
        };
        let (_rt, mut app, window, node) = text_app("A\u{1F30D}B", Some(400.0));
        frame_text(&mut app, window);
        let atlases = {
            let tree = app.window(window).expect("窗口存在").tree();
            let line = tree.text_line(node).expect("line");
            let scale = line.scale;
            line.glyph_runs()
                .flat_map(|run| run.positioned_glyphs(scale))
                .map(|glyph| glyph.tile.atlas)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            atlases,
            vec![
                crate::paint::atlas::AtlasKind::Glyph,
                crate::paint::atlas::AtlasKind::ColorGlyph,
                crate::paint::atlas::AtlasKind::Glyph,
            ],
            "只有 emoji 进彩色图集，拉丁字形仍走 R8 图集"
        );
        let generation = app.text_runtime.glyph_atlas.atlas_epoch();
        let color_generation = app.text_runtime.glyph_atlas.color_atlas_epoch();
        let _ = app.frame(window).expect("窗口存在").expect("帧");
        assert_eq!(
            app.text_runtime.glyph_atlas.atlas_epoch(),
            generation,
            "单色图集不得因 emoji 换代"
        );
        assert_eq!(
            app.text_runtime.glyph_atlas.color_atlas_epoch(),
            color_generation,
            "彩色图集未增长/清空时代际不变"
        );
        assert!(
            app.color_glyph_page_pixels().is_some(),
            "出现彩色字形后必须建立彩色字形页"
        );
    }

    #[test]
    fn an_ample_atlas_reports_zero_skipped_glyphs() {
        let (_rt, mut app, window, _node) = text_app("hello", Some(200.0));

        let report = frame_text(&mut app, window);
        assert!(
            report.rasterized > 0,
            "本帧必须真的光栅（report: {report:?}）"
        );
        assert_eq!(
            report.skipped_glyphs, 0,
            "512² 的页放得下 5 个字形（report: {report:?}）"
        );
        assert!(
            !app.text_diagnostics()
                .iter()
                .any(|diagnostic| matches!(diagnostic, TextDiagnostic::AtlasFull { .. })),
            "没有软失败就不该有 AtlasFull 诊断（diagnostics: {:?}）",
            app.text_diagnostics()
        );
        let tree = app.window(window).expect("窗口存在").tree();
        assert_eq!(tree.text_layout_dirty_len(), 0, "没有软失败就不该重新入队");
    }

    #[test]
    fn normalized_runs_emit_one_invalid_text_run_diagnostic() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let content = TextContent::new("a界b", TextStylePatch::new(px(16.0))).with_runs([
            TextRun::new(0..1, TextStylePatch::new(px(16.0))),
            TextRun::new(1..2, TextStylePatch::new(px(16.0))),
            TextRun::new(4..6, TextStylePatch::new(px(16.0))),
        ]);
        assert_eq!(content.normalized_runs(), 2, "构造期两个 run 被改动");
        let node = {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            let node = NodeBuilder::text("", TextStylePatch::new(px(16.0)))
                .style(text_style(Some(200.0)))
                .build(w.tree_mut(), root)
                .expect("挂载成功");
            assert!(w.tree_mut().set_text_content(node, content), "文本载荷");
            node
        };
        let _ = frame_text(&mut app, window);
        let invalid: Vec<_> = app
            .text_diagnostics()
            .iter()
            .filter(|diagnostic| matches!(diagnostic, TextDiagnostic::InvalidTextRun { .. }))
            .cloned()
            .collect();
        assert_eq!(
            invalid,
            vec![TextDiagnostic::InvalidTextRun { runs: 2 }],
            "归一化计数必须成为可观测诊断（diagnostics: {:?}）",
            app.text_diagnostics()
        );
        assert!(
            app.window(window)
                .expect("窗口存在")
                .tree()
                .text_line(node)
                .is_some(),
            "归一化后的 runs 仍必须正常成形（不失败）"
        );

        assert!(app.grow_glyph_atlas_for_test(), "512² → 1024² 必须成功");
        app.repaint_text_if_atlas_changed();
        let _ = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("重排不报错");
        let count = app
            .text_diagnostics()
            .iter()
            .filter(|diagnostic| matches!(diagnostic, TextDiagnostic::InvalidTextRun { runs: 2 }))
            .count();
        assert_eq!(
            count,
            1,
            "同一诊断去重，不随 pass 刷屏: {:?}",
            app.text_diagnostics()
        );
    }

    #[test]
    fn a_deferred_line_fills_the_missing_glyphs_once_capacity_returns() {
        let text = "ABCDEFGHIJ0123456789";
        let (_rt, mut app, window, node) = text_app(text, Some(400.0));
        constrain_glyph_atlas(&mut app);
        let first = frame_text(&mut app, window);
        assert!(
            first.skipped_glyphs > 0,
            "受限图集必须触发软失败（report: {first:?}）"
        );
        assert_eq!(first.reruns, 0, "帧内不得重排重试（report: {first:?}）");

        app.force_glyph_atlas_extents_for_test(512, 512, crate::paint::atlas::MAX_GLYPH_PAGES);
        app.text_runtime.glyph_atlas.clear();
        let retried = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("容量恢复后不得报错");
        assert_eq!(
            retried.skipped_glyphs, 0,
            "容量恢复后不得再软失败（report: {retried:?}）"
        );
        assert_eq!(retried.reruns, 0, "帧内不得重排重试（report: {retried:?}）");
        assert!(
            retried.laid >= 1,
            "软失败的行必须被重排（report: {retried:?}）"
        );
        let line = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_line(node)
            .expect("行快照");
        let drawn: usize = line.glyph_runs().map(|run| run.len()).sum();
        assert_eq!(
            drawn,
            text.chars().count(),
            "容量恢复后的重排必须把少画的字形全部补上"
        );
        assert_eq!(
            line.atlas_generation,
            app.text_runtime.glyph_atlas.atlas_epoch()
        );
    }

    #[test]
    fn atlas_generation_change_invalidates_lines_through_the_unique_entry() {
        let (_rt, mut app, window, node) = text_app("1,234.56", Some(200.0));
        let _ = frame_text(&mut app, window);
        let old_generation = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_line(node)
            .expect("行快照")
            .atlas_generation;
        assert_eq!(old_generation, app.text_runtime.glyph_atlas.atlas_epoch());

        assert!(app.grow_glyph_atlas_for_test(), "512² → 1024² 必须成功");
        app.repaint_text_if_atlas_changed();
        {
            let tree = app.window(window).expect("窗口存在").tree();
            assert!(
                tree.text_line(node).is_none(),
                "换代必须清掉旧 ShapedLine（否则 paint 会重编旧 UV）"
            );
            assert_eq!(tree.text_layout_dirty_len(), 1, "节点必须进入重排队列");
        }

        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("重排不报错");
        assert!(report.laid >= 1, "必须真正重光栅（report: {report:?}）");
        let line = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_line(node)
            .expect("行快照");
        assert_eq!(
            line.atlas_generation,
            app.text_runtime.glyph_atlas.atlas_epoch(),
            "重光栅必须使用当前图集代际"
        );
        assert_ne!(line.atlas_generation, old_generation, "换代后必须换新代际");
    }
    #[test]
    fn evicting_one_page_only_relayouts_the_rows_that_reference_it() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let sizes = [10.0f32, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0];
        {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            for (index, size) in sizes.iter().copied().enumerate() {
                NodeBuilder::text(format!("row {index} item"), TextStylePatch::new(px(size)))
                    .style(text_style(Some(200.0)))
                    .build(w.tree_mut(), root)
                    .expect("挂载成功");
            }
        }
        let _ = frame_text(&mut app, window);
        assert_eq!(
            app.text_runtime.glyph_atlas.page_count(),
            u16::try_from(sizes.len()).expect("页数"),
            "8 个 ppem 必须各占一页"
        );
        let page_zero_epoch = app
            .text_runtime
            .glyph_atlas
            .page_epoch_of(AtlasKind::Glyph, 0)
            .expect("page 0");
        let other_epochs: Vec<u32> = (1..sizes.len())
            .map(|page| {
                app.text_runtime
                    .glyph_atlas
                    .page_epoch_of(AtlasKind::Glyph, u16::try_from(page).expect("page"))
                    .expect("page epoch")
            })
            .collect();

        assert!(
            app.evict_glyph_atlas_page_for_probe(AtlasKind::Glyph, 0),
            "页淘汰必须成功"
        );
        assert_ne!(
            app.text_runtime
                .glyph_atlas
                .page_epoch_of(AtlasKind::Glyph, 0),
            Some(page_zero_epoch),
            "被淘汰页必须换代"
        );
        app.repaint_text_if_atlas_changed();
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("页淘汰重排不报错");
        assert_eq!(
            (report.laid, report.reused),
            (1, 7),
            "只有引用被淘汰页的行回落，其余行必须命中复用（report: {report:?}）"
        );
        assert!(
            report.rasterized > 0,
            "回落的行必须重新光栅（report: {report:?}）"
        );
        for (offset, epoch) in other_epochs.into_iter().enumerate() {
            let page = u16::try_from(offset + 1).expect("page");
            assert_eq!(
                app.text_runtime
                    .glyph_atlas
                    .page_epoch_of(AtlasKind::Glyph, page),
                Some(epoch),
                "未淘汰页的 epoch 不得变化"
            );
        }
    }

    #[test]
    fn a_color_page_eviction_never_invalidates_mono_rows() {
        if crate::text::raster::probe_emoji_font().is_none() {
            eprintln!("skip: no color emoji font available on this device");
            return;
        }
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            for text in ["plain ascii", "\u{1F30D}\u{1F468}"] {
                NodeBuilder::text(text, TextStylePatch::new(px(16.0)))
                    .style(text_style(Some(200.0)))
                    .build(w.tree_mut(), root)
                    .expect("挂载成功");
            }
        }
        let _ = frame_text(&mut app, window);
        assert!(
            app.text_runtime.glyph_atlas.color_page_count() >= 1,
            "前置：彩色页必须已建立"
        );
        let mono_epoch = app.text_runtime.glyph_atlas.atlas_epoch();
        assert!(
            app.evict_glyph_atlas_page_for_probe(AtlasKind::ColorGlyph, 0),
            "彩色页淘汰必须成功"
        );
        assert_eq!(
            app.text_runtime.glyph_atlas.atlas_epoch(),
            mono_epoch,
            "彩色页淘汰不得 bump 单色图集 epoch"
        );
        app.repaint_text_if_atlas_changed();
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("彩色页淘汰重排不报错");
        assert_eq!(
            (report.laid, report.reused),
            (1, 1),
            "只有彩色字形行回落，单色行必须复用（report: {report:?}）"
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_page_eviction_reproduces_the_same_page_pixels() {
        let (_rt, mut app, window, _node) = text_app("epoch pixels", Some(200.0));
        let _ = frame_text(&mut app, window);
        let before = super::glyph_page_pixels_all(&app);
        assert!(
            before
                .iter()
                .any(|(_, pixels)| pixels.iter().any(|byte| *byte != 0)),
            "前置：页里必须有字形像素"
        );

        assert!(
            app.evict_glyph_atlas_page_for_probe(AtlasKind::Glyph, 0),
            "页淘汰必须成功"
        );
        app.repaint_text_if_atlas_changed();
        let _ = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("页淘汰重排不报错");
        let after = super::glyph_page_pixels_all(&app);
        assert_eq!(after.len(), before.len(), "页数不得因淘汰而变化");
        for (index, ((before_size, before_pixels), (after_size, after_pixels))) in
            before.iter().zip(after.iter()).enumerate()
        {
            assert_eq!(after_size, before_size, "页 {index} 尺寸不得变化");
            assert_eq!(
                after_pixels, before_pixels,
                "页 {index} 淘汰后重光栅的像素必须与淘汰前逐字节一致"
            );
        }
    }

    #[test]
    fn stale_text_line_is_skipped_by_paint_and_healed_next_frame() {
        let (_rt, mut app, window, node) = text_app("1,234.56", Some(200.0));

        app.repaint_text_if_atlas_changed();
        let _ = frame_text(&mut app, window);
        let width = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_content_width(node);
        let current = app.text_runtime.glyph_atlas.atlas_epoch();
        let stale = {
            let mut line = app
                .window(window)
                .expect("窗口存在")
                .tree()
                .text_line(node)
                .expect("行快照");
            line.atlas_generation = current.wrapping_add(1);
            Rc::new(line)
        };
        assert!(
            app.window_mut(window)
                .expect("窗口存在")
                .tree_mut()
                .set_text_line(node, stale, width)
        );

        let requests = app.frame_requests();
        let _ = app.frame(window).expect("帧").expect("首帧不报错");
        {
            let target = app.window(window).expect("窗口存在");
            let encoded = target
                .tree()
                .chunk_of(node)
                .and_then(|chunk| target.scene().chunk_primitives(chunk))
                .is_some_and(|primitives| {
                    primitives
                        .iter()
                        .any(|primitive| matches!(primitive, Primitive::GlyphRun(_)))
                });
            assert!(!encoded, "旧代际行本帧不得编码 GlyphRun（旧 UV）");
        }
        assert!(
            app.frame_requests() > requests,
            "硬校验必须请求下一帧补齐（stale_text 处理）"
        );

        let _ = app.frame(window).expect("帧").expect("补齐帧不报错");
        let line = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_line(node)
            .expect("行快照");
        assert_eq!(
            line.atlas_generation,
            app.text_runtime.glyph_atlas.atlas_epoch(),
            "下一帧必须用当前图集代际重光栅"
        );
        assert!(
            line.glyph_runs().any(|run| !run.is_empty()),
            "重光栅后必须真的有字形（不是永久跳过）"
        );
    }

    #[test]
    fn a_node_text_inline_box_lands_in_the_shaped_line() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let spec = InlineBoxSpec {
            id: 7,
            index: 1,
            size: crate::math::LogicalSize::new(px(12.0), px(12.0)),
            baseline: None,
            align: InlineAlign::Baseline,
            paint: None,
        };
        let node = {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            NodeBuilder::text("a b", TextStylePatch::new(px(16.0)))
                .inline_boxes([spec])
                .style(text_style(Some(200.0)))
                .build(w.tree_mut(), root)
                .expect("挂载成功")
        };
        let report = frame_text(&mut app, window);
        assert!(report.laid > 0, "the text node must be laid out");
        let line = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_line(node)
            .expect("laid line");
        let inline = line
            .lines
            .iter()
            .flat_map(|shaped| shaped.items.iter())
            .find_map(|item| match item {
                crate::text::ShapedTextItem::InlineBox(inline) => Some(inline),
                crate::text::ShapedTextItem::GlyphRun(_) => None,
            })
            .expect("the inline box lands in the shaped line");
        assert_eq!(inline.id, 7);
        assert_eq!(
            inline.rect.size,
            crate::math::LogicalSize::new(px(12.0), px(12.0)),
            "the inline box keeps its requested size"
        );
    }

    #[test]
    fn a_node_text_ellipsis_truncates_to_the_max_lines() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let mut ellipsis_style = TextStylePatch::new(px(16.0));
        ellipsis_style.overflow = Some(TextOverflow::Ellipsis);
        ellipsis_style.max_lines = Some(1);
        let mut clip_style = TextStylePatch::new(px(16.0));
        clip_style.overflow = Some(TextOverflow::Clip);
        let long = "the quick brown fox jumps over the lazy dog";
        let node = {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            NodeBuilder::text(long, ellipsis_style)
                .style(text_style(Some(120.0)))
                .build(w.tree_mut(), root)
                .expect("挂载成功")
        };
        let control = {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            NodeBuilder::text(long, clip_style)
                .style(text_style(Some(120.0)))
                .build(w.tree_mut(), root)
                .expect("挂载成功")
        };
        frame_text(&mut app, window);
        let ellipsis = {
            let tree = app.window(window).expect("窗口存在").tree();
            (
                tree.text_line(node).expect("laid line"),
                tree.text_line(control).expect("control line"),
            )
        };
        assert!(
            ellipsis.1.lines.len() > 1,
            "the control text wraps past the max visible lines"
        );
        assert_eq!(
            ellipsis.0.lines.len(),
            1,
            "ellipsis truncates the visible line count"
        );
        assert!(
            ellipsis.0.width <= px(121.0),
            "the ellipsized line stays inside the measure width"
        );
        assert!(
            ellipsis.0.glyph_runs().any(|run| !run.is_empty()),
            "the truncated line still carries glyphs"
        );
        assert_eq!(
            ellipsis.0.text.as_str(),
            long,
            "the shaped line keeps the logical text"
        );
    }

    #[test]
    fn identical_text_nodes_share_one_laid_line() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        let mount = |app: &mut App, text: &str| {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            NodeBuilder::text(text, TextStylePatch::new(px(16.0)))
                .style(text_style(Some(200.0)))
                .build(w.tree_mut(), root)
                .expect("挂载成功")
        };
        let first = mount(&mut app, "shared line");
        let second = mount(&mut app, "shared line");
        let report = frame_text(&mut app, window);
        assert_eq!(
            report.laid, 1,
            "同文本同宽度只允许光栅一次（report: {report:?}）"
        );
        assert_eq!(
            report.reused, 1,
            "第二个节点必须命中共享行（report: {report:?}）"
        );
        let tree = app.window(window).expect("窗口存在").tree();
        let left = tree.text_slot(first).expect("第一槽");
        let right = tree.text_slot(second).expect("第二槽");
        assert!(
            std::sync::Arc::ptr_eq(
                left.block().expect("第一块"),
                right.block().expect("第二块")
            ),
            "同布局必须共享同一个 Arc<TextBlock>"
        );
    }

    #[test]
    fn relayout_hits_the_shared_line_cache_without_rasterizing() {
        let (_rt, mut app, window, _node) = text_app("cache the line", Some(200.0));
        let first = frame_text(&mut app, window);
        assert_eq!(first.laid, 1, "首帧必须光栅（report: {first:?}）");
        {
            let tree = app.window_mut(window).expect("窗口存在").tree_mut();
            assert_eq!(tree.invalidate_text_lines(), 1);
        }
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("重排不报错");
        assert_eq!(
            (report.laid, report.reused),
            (0, 1),
            "行失效后必须命中共享行缓存而不是重新光栅（report: {report:?}）"
        );
        assert_eq!(report.rasterized, 0, "命中行缓存不得再光栅");
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_color_only_change_reemits_without_relayout_or_raster() {
        let (_rt, mut app, window, node) = text_app("hello color", Some(200.0));
        let first = frame_text(&mut app, window);
        assert_eq!(first.laid, 1, "首帧必须布局（report: {first:?}）");
        let shaped_before = app.text_runtime.text.shape_count();
        let layout_before = std::sync::Arc::clone(
            &app.window(window)
                .expect("窗口存在")
                .tree()
                .text_slot(node)
                .expect("文本槽")
                .block()
                .expect("文本模型")
                .layouts()[0],
        );
        let recolored = TextContent::new(
            "hello color",
            TextStylePatch::new(px(16.0)).with_color(crate::paint::color::Color::WHITE),
        );
        assert!(
            app.window_mut(window)
                .expect("窗口存在")
                .tree_mut()
                .set_text_content(node, recolored)
        );
        let pass = app
            .refresh_text(window)
            .expect("窗口存在")
            .expect("shape 不报错");
        assert_eq!(
            pass.skipped, 1,
            "颜色变化必须走「已形状」快路径（pass: {pass:?}）"
        );
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("layout 不报错");
        assert_eq!(
            (report.laid, report.rasterized),
            (0, 0),
            "颜色只重 emit，不得重排/重光栅（report: {report:?}）"
        );
        assert_eq!(
            app.text_runtime.text.shape_count(),
            shaped_before,
            "颜色不得进入形状缓存键"
        );
        let tree = app.window(window).expect("窗口存在").tree();
        let slot = tree.text_slot(node).expect("文本槽");
        assert!(
            std::sync::Arc::ptr_eq(
                &slot.block().expect("文本模型").layouts()[0],
                &layout_before
            ),
            "颜色变化必须复用同一段落布局"
        );
        assert!(
            tree.get(node)
                .expect("节点存在")
                .dirty()
                .contains(crate::node::dirty::DirtyFlags::PAINT),
            "颜色变化只标 PAINT"
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_width_change_misses_layout_but_hits_shape_and_tiles() {
        let (_rt, mut app, window, first) = text_app("width change", Some(200.0));
        let initial = frame_text(&mut app, window);
        assert_eq!(initial.laid, 1);
        let shaped_before = app.text_runtime.text.shape_count();
        let second = {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            NodeBuilder::text("width change", TextStylePatch::new(px(16.0)))
                .style(text_style(Some(120.0)))
                .build(w.tree_mut(), root)
                .expect("挂载成功")
        };
        let report = frame_text(&mut app, window);
        assert_eq!(report.laid, 1, "新宽度必须重排一次（report: {report:?}）");
        assert_eq!(
            app.text_runtime.text.shape_count(),
            shaped_before,
            "宽度变化必须命中形状缓存"
        );
        assert_eq!(
            report.rasterized, 0,
            "宽度变化只查表、不光栅（report: {report:?}）"
        );
        assert!(
            report.tiles_reused > 0,
            "宽度变化必须命中字形 UV（report: {report:?}）"
        );
        let tree = app.window(window).expect("窗口存在").tree();
        let left = tree.text_slot(first).expect("第一槽");
        let right = tree.text_slot(second).expect("第二槽");
        assert!(
            !std::sync::Arc::ptr_eq(
                &left.block().expect("左块").layouts()[0],
                &right.block().expect("右块").layouts()[0]
            ),
            "不同宽度的段落布局不得共享"
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn an_atlas_epoch_change_reemits_without_reshape() {
        let (_rt, mut app, window, node) = text_app("epoch only", Some(200.0));
        let _ = frame_text(&mut app, window);
        let shaped_before = app.text_runtime.text.shape_count();
        assert!(app.grow_glyph_atlas_for_test(), "单色页扩容必须成功");
        app.repaint_text_if_atlas_changed();
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("换代重排不报错");
        assert_eq!(report.laid, 1, "换代后必须重发射（report: {report:?}）");
        assert_eq!(
            app.text_runtime.text.shape_count(),
            shaped_before,
            "图集换代不得重跑整形"
        );
        let tree = app.window(window).expect("窗口存在").tree();
        let slot = tree.text_slot(node).expect("文本槽");
        assert_eq!(
            slot.generation(),
            app.text_runtime.glyph_atlas.atlas_epoch(),
            "重发射必须使用当前图集代际"
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn steady_raster_budget_defers_glyphs_and_never_caches_placeholders() {
        let text = "0123456789".repeat(10);
        let (_rt, mut app, window, node) = text_app(&text, Some(2000.0));
        app.text_runtime.text_budget_frames = 0;
        let first = frame_text(&mut app, window);
        assert!(
            first.deferred_glyphs > 0,
            "稳态预算 64/帧必须延后字形（report: {first:?}）"
        );
        {
            let tree = app.window(window).expect("窗口存在").tree();
            let slot = tree.text_slot(node).expect("文本槽");
            assert!(slot.raster_pending(), "延后帧必须带「待补齐」标记");
            assert_eq!(tree.text_layout_dirty_len(), 1, "延后节点必须重新入队");
        }
        assert_eq!(
            app.text_runtime.text_cache.len(),
            0,
            "带占位的行不得进入渲染缓存"
        );
        let mut frames = 1usize;
        while app.text_runtime.text_cache.len() == 0 {
            let _ = app
                .layout_text(window)
                .expect("窗口存在")
                .expect("补齐帧不报错");
            frames += 1;
            assert!(frames < 8, "跨帧补齐不收敛");
        }
        assert!(frames > 1, "100 个字形在 64/帧 预算下必须跨帧补齐");
        let tree = app.window(window).expect("窗口存在").tree();
        let slot = tree.text_slot(node).expect("文本槽");
        assert!(!slot.raster_pending(), "补齐后必须清掉待补齐标记");
        let _ = slot;
        let drawn = run_quads(tree, node);
        assert_eq!(drawn.len(), text.chars().count(), "补齐后必须画满全部字形");
        assert!(
            drawn.iter().all(|quad| !quad.is_blank()),
            "补齐后的字形不得残留空白占位"
        );
    }

    fn mount_text_grid_for_atlas(app: &mut App, window: WindowId, rows: usize, columns: usize) {
        let root = app.window(window).expect("窗口存在").tree().root();
        let tree = app.window_mut(window).expect("窗口存在").tree_mut();
        for row in 0..rows {
            for column in 0..columns {
                NodeBuilder::text(
                    smol_str::format_smolstr!("cell {row},{column}"),
                    TextStylePatch::new(px(11.0)),
                )
                .layout_override(crate::math::LogicalRect::new(
                    px(column as f32 * 96.0),
                    px(row as f32 * 16.0),
                    px(94.0),
                    px(14.0),
                ))
                .build(tree, root)
                .expect("文本单元");
            }
        }
        for index in 0..columns {
            NodeBuilder::boxed()
                .layout_override(crate::math::LogicalRect::new(
                    px(0.0),
                    px(index as f32 * 4.0),
                    px(8.0),
                    px(4.0),
                ))
                .build(tree, root)
                .expect("非文本节点");
        }
    }

    #[test]
    fn an_atlas_epoch_bump_fans_out_to_every_text_node_exactly_once() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        mount_text_grid_for_atlas(&mut app, window, 32, 32);
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let text_nodes = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_nodes()
            .len();
        assert_eq!(text_nodes, 32 * 32, "前置：1024 个文本节点");
        let _ = app.frame(window).expect("窗口存在").expect("稳定帧");
        assert_eq!(app.text_runtime.atlas_fanout, 0, "没有换代时不得扇出");

        let bumps = app.text_runtime.glyph_atlas.epoch_bumps();
        assert!(
            app.text_runtime.glyph_atlas.force_rebuild(AtlasKind::Glyph),
            "强制重建必须成功"
        );
        assert_eq!(
            app.text_runtime.glyph_atlas.epoch_bumps(),
            bumps + 1,
            "重建只允许一次换代"
        );
        let _ = app.frame(window).expect("窗口存在").expect("换代帧");
        assert_eq!(
            app.text_runtime.atlas_fanout, text_nodes,
            "一次换代必须把全部文本节点标记一次（9k 非文本不进扇出）"
        );

        let _ = app.frame(window).expect("窗口存在").expect("换代后第一帧");
        assert_eq!(
            app.text_runtime.atlas_fanout, 0,
            "同一帧只扇出一次，后续帧必须归零"
        );
        let tree = app.window(window).expect("窗口存在").tree();
        for node in tree.text_nodes() {
            let line = tree.text_line(*node).expect("换代后必须重发射文本行");
            assert_eq!(
                line.atlas_generation,
                app.text_runtime.glyph_atlas.atlas_epoch(),
                "扇出后重新发射的行必须带当前 App 级 epoch"
            );
            assert!(
                line.glyph_runs().any(|run| !run.is_empty()),
                "扇出后面板必须真的画出字形"
            );
        }
    }

    fn glyph_quad_identity(app: &App, window: WindowId) -> Vec<(u8, [u16; 4], u8, u8)> {
        let tree = app.window(window).expect("窗口存在").tree();
        let mut identity = Vec::new();
        for node in tree.text_nodes() {
            for quad in run_quads(tree, *node) {
                identity.push((quad.page, quad.uv, quad.gw, quad.gh));
            }
        }
        identity
    }

    #[test]
    fn a_tile_preserving_epoch_bump_reuses_runs_without_raster_or_relayout() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        mount_text_grid_for_atlas(&mut app, window, 32, 32);
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let text_nodes = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_nodes()
            .len();
        assert_eq!(text_nodes, 32 * 32, "前置：1024 个文本节点");
        let identity = glyph_quad_identity(&app, window);
        assert!(identity.len() >= text_nodes, "前置：每行至少一个字形");
        let glyphs = identity.len();

        assert!(
            app.text_runtime.glyph_atlas.force_rebuild(AtlasKind::Glyph),
            "强制重建必须成功"
        );
        app.repaint_text_if_atlas_changed();
        assert_eq!(
            app.text_runtime.atlas_fanout, text_nodes,
            "换代仍必须扇出全部文本节点"
        );

        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("换代重排不报错");
        assert_eq!(report.laid, 0, "tile 原位 ⇒ 不得重排（report: {report:?}）");
        assert_eq!(
            report.reused, text_nodes,
            "tile 原位 ⇒ 全部行复用（report: {report:?}）"
        );
        assert_eq!(
            report.rasterized, 0,
            "tile 原位 ⇒ 不得光栅（report: {report:?}）"
        );
        assert_eq!(
            report.tiles_reused, glyphs,
            "复用必须覆盖全部字形（report: {report:?}）"
        );

        let epoch = app.text_runtime.glyph_atlas.atlas_epoch();
        let tree = app.window(window).expect("窗口存在").tree();
        for node in tree.text_nodes() {
            let line = tree.text_line(*node).expect("复用行必须可发射");
            assert_eq!(
                line.atlas_generation, epoch,
                "复用行必须换成当前图集代际（旧代际会被 paint 硬性跳过）"
            );
            assert!(
                line.glyph_runs().any(|run| !run.is_empty()),
                "复用行必须仍画出字形"
            );
        }
        assert_eq!(
            glyph_quad_identity(&app, window),
            identity,
            "复用必须逐字形保留 page/UV/尺寸"
        );

        let _ = app.frame(window).expect("窗口存在").expect("换代帧");
        let target = app.window(window).expect("窗口存在");
        for node in target.tree().text_nodes() {
            let chunk = target.tree().chunk_of(*node).expect("文本节点的 chunk");
            let primitives = target
                .scene()
                .chunk_primitives(chunk)
                .expect("chunk primitives");
            assert!(
                primitives.iter().any(|primitive| matches!(
                    primitive,
                    Primitive::GlyphRun(run) if !run.glyphs.is_empty()
                )),
                "复用行必须在换代帧里真的画出字形"
            );
        }
    }

    fn node_quad_identity(
        app: &App,
        window: WindowId,
        node: NodeId,
    ) -> Vec<(u8, [u16; 4], u8, u8)> {
        let tree = app.window(window).expect("窗口存在").tree();
        let mut identity = Vec::new();
        for quad in run_quads(tree, node) {
            identity.push((quad.page, quad.uv, quad.gw, quad.gh));
        }
        identity
    }

    #[test]
    fn a_hit_on_a_newer_tile_generation_never_keeps_the_stale_quads() {
        let (_rt, mut app, window, first) = text_app("same layout row", Some(200.0));
        let second = {
            let w = app.window_mut(window).expect("窗口存在");
            let root = w.tree().root();
            NodeBuilder::text("same layout row", TextStylePatch::new(px(16.0)))
                .style(text_style(Some(200.0)))
                .build(w.tree_mut(), root)
                .expect("挂载成功")
        };
        let _ = frame_text(&mut app, window);
        let first_stale = node_quad_identity(&app, window, first);
        let second_stale = node_quad_identity(&app, window, second);
        assert!(!first_stale.is_empty(), "前置：两行都有字形");
        assert_eq!(
            first_stale, second_stale,
            "前置：同布局两行共享同一份四边形"
        );

        assert!(app.grow_glyph_atlas_for_test(), "页扩容必须成功");
        app.window_mut(window)
            .expect("窗口存在")
            .tree_mut()
            .invalidate_text_line(first);
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("重排不报错");
        assert_eq!(
            (report.laid, report.reused),
            (1, 0),
            "只有被失效的行重排（report: {report:?}）"
        );

        app.window_mut(window)
            .expect("窗口存在")
            .tree_mut()
            .invalidate_text_line(second);
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("重排不报错");
        assert_eq!(
            report.reused, 1,
            "第二行必须重新装载四边形（report: {report:?}）"
        );
        let first_fresh = node_quad_identity(&app, window, first);
        let second_fresh = node_quad_identity(&app, window, second);
        assert_ne!(first_fresh, first_stale, "扩容后 UV 必须全体更新");
        assert_eq!(
            second_fresh, first_fresh,
            "命中新世代条目时第二行必须换成新四边形，不得保留旧 UV"
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_tile_preserving_epoch_bump_reproduces_the_same_page_pixels() {
        let (_rt, mut app, window, _node) = text_app("epoch pixels", Some(200.0));
        let _ = frame_text(&mut app, window);
        app.upload_atlas_pages();
        let before = super::glyph_page_pixels(&app);
        assert!(
            before.1.iter().any(|byte| *byte != 0),
            "前置：页里必须有字形像素"
        );

        assert!(
            app.text_runtime.glyph_atlas.force_rebuild(AtlasKind::Glyph),
            "强制重建必须成功"
        );
        app.upload_atlas_pages();
        let after = super::glyph_page_pixels(&app);
        assert_eq!(after.0, before.0, "重建不得改变页尺寸");
        assert_eq!(after.1, before.1, "同尺寸重建必须重上传同一份像素");
    }

    #[test]
    fn a_tile_moving_epoch_bump_falls_back_to_full_relayout() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        mount_text_grid_for_atlas(&mut app, window, 8, 8);
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let text_nodes = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_nodes()
            .len();
        assert_eq!(text_nodes, 64, "前置：64 个文本节点");
        let identity = glyph_quad_identity(&app, window);
        let page_epoch = app
            .text_runtime
            .glyph_atlas
            .page_epoch_of(AtlasKind::Glyph, 0)
            .expect("page 0");

        assert!(app.grow_glyph_atlas_for_test(), "页扩容必须成功");
        assert_ne!(
            app.text_runtime
                .glyph_atlas
                .page_epoch_of(AtlasKind::Glyph, 0),
            Some(page_epoch),
            "扩容会重建页 ⇒ 页 epoch 必须变化"
        );
        app.repaint_text_if_atlas_changed();
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("扩容重排不报错");
        assert_eq!(
            report.reused, 0,
            "tile 移动 ⇒ 不得复用（report: {report:?}）"
        );
        assert_eq!(
            report.laid, text_nodes,
            "tile 移动 ⇒ 全部行重排（report: {report:?}）"
        );
        assert!(
            report.rasterized > 0,
            "tile 移动 ⇒ 必须重光栅（report: {report:?}）"
        );
        assert_ne!(
            glyph_quad_identity(&app, window),
            identity,
            "重排后 UV 必须换到新页尺寸"
        );
    }

    #[test]
    fn an_epoch_bump_only_relayouts_the_rows_whose_quads_changed() {
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        mount_text_grid_for_atlas(&mut app, window, 2, 2);
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let nodes = app
            .window(window)
            .expect("窗口存在")
            .tree()
            .text_nodes()
            .to_vec();
        assert_eq!(nodes.len(), 4, "前置：4 个文本节点");

        assert!(
            app.text_runtime.glyph_atlas.force_rebuild(AtlasKind::Glyph),
            "强制重建必须成功"
        );
        app.repaint_text_if_atlas_changed();
        app.window_mut(window)
            .expect("窗口存在")
            .tree_mut()
            .set_text_content(
                nodes[1],
                TextContent::new("cell 9,9", TextStylePatch::new(px(11.0))),
            );
        app.refresh_text(window)
            .expect("窗口存在")
            .expect("整形不报错");
        let report = app
            .layout_text(window)
            .expect("窗口存在")
            .expect("混合重排不报错");
        assert_eq!(
            report.laid, 1,
            "只有内容变化的行必须重排（report: {report:?}）"
        );
        assert_eq!(
            report.reused, 3,
            "tile 未移动的行必须复用（report: {report:?}）"
        );
    }

    #[test]
    fn opening_a_page_for_a_new_ppem_never_bumps_the_atlas_epoch() {
        let (_rt, mut app, window, node) = text_app("row 1 item", Some(200.0));
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let epoch = app.text_runtime.glyph_atlas.atlas_epoch();
        let color_epoch = app.text_runtime.glyph_atlas.color_atlas_epoch();

        let one_five = crate::math::DevicePixelRatio::new(1.5).expect("dpr");
        app.window_mut(window)
            .expect("窗口存在")
            .set_device_pixel_ratio(one_five);
        let _ = app.frame(window).expect("窗口存在").expect("DPR 帧");
        let _ = app.frame(window).expect("窗口存在").expect("DPR 补齐帧");

        assert_eq!(
            app.text_runtime.glyph_atlas.atlas_epoch(),
            epoch,
            "拖窗到不同 DPI 只 bump 窗口 dpi_epoch，不得 bump App 级图集 epoch"
        );
        assert_eq!(
            app.text_runtime.glyph_atlas.color_atlas_epoch(),
            color_epoch
        );
        assert_eq!(
            app.text_runtime.atlas_fanout, 0,
            "DPR 变化不得触发文本节点扇出"
        );
        let window_state = app.window(window).expect("窗口存在");
        let tree = window_state.tree();
        let slot = tree.text_slot(node).expect("文本槽");
        assert_eq!(
            slot.dpi_epoch(),
            window_state.dpi_epoch(),
            "文本槽必须按新窗口 dpi_epoch 重解析字形"
        );
        let line = tree.text_line(node).expect("文本行");
        assert_eq!(
            line.atlas_generation,
            app.text_runtime.glyph_atlas.atlas_epoch(),
            "DPR 变化后重发射的行仍带当前 atlas epoch"
        );
        assert!(
            line.glyph_runs().any(|run| !run.is_empty()),
            "DPR 变化后必须重新解析出字形"
        );
    }

    #[test]
    fn a_font_stack_change_bumps_the_epoch_and_fans_out_in_one_frame() {
        let (_rt, mut app, window, _node) = text_app("row 1 item", Some(200.0));
        let _ = app.frame(window).expect("窗口存在").expect("首帧");
        let epoch = app.text_runtime.glyph_atlas.atlas_epoch();
        app.set_font_stack(crate::text::FontStack::new(["Segoe UI"]));
        assert!(
            app.text_runtime.glyph_atlas.atlas_epoch() > epoch,
            "字体栈变化必须换代（清空页表）"
        );
        let _ = app.frame(window).expect("窗口存在").expect("换代帧");
        assert_eq!(app.text_runtime.atlas_fanout, 1, "单文本节点换代扇出一次");
        let _ = app.frame(window).expect("窗口存在").expect("稳定帧");
        assert_eq!(app.text_runtime.atlas_fanout, 0);
    }

    fn per_text_node_bytes(app: &App, window: WindowId) -> f64 {
        app.window(window)
            .expect("窗口存在")
            .tree()
            .text_node_memory_per_node()
    }
    #[test]
    fn text_node_memory_stays_under_budget_and_does_not_grow_with_node_count() {
        let (_rt, mut one_k) = new_app();
        let one_window = one_k.create_window(WindowOptions::default());
        mount_text_grid_for_atlas(&mut one_k, one_window, 32, 32);
        for _ in 0..3 {
            let _ = one_k.frame(one_window).expect("窗口存在").expect("帧");
        }
        let per_small = per_text_node_bytes(&one_k, one_window);

        let (_rt2, mut five_k) = new_app();
        let five_window = five_k.create_window(WindowOptions::default());
        mount_text_grid_for_atlas(&mut five_k, five_window, 80, 64);
        for _ in 0..3 {
            let _ = five_k.frame(five_window).expect("窗口存在").expect("帧");
        }
        let per_large = per_text_node_bytes(&five_k, five_window);

        eprintln!(
            "M4-05b text-node-bytes per_small={per_small:.1} per_large={per_large:.1} budget=972.0"
        );
        assert!(
            per_small <= 972.0,
            "文本节点每节点内存 {per_small:.1} B 超过 0.95 KB"
        );
        assert!(
            per_large <= 972.0,
            "文本节点每节点内存 {per_large:.1} B 超过 0.95 KB"
        );
        let delta = (per_large - per_small).abs() / per_small;
        assert!(
            delta <= 0.05,
            "1k/5k 每节点差值 {:.2}% 超过 5%（1k {per_small:.1} B，5k {per_large:.1} B）",
            delta * 100.0
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_multi_page_glyph_atlas_uploads_every_layer() {
        use crate::{paint::atlas::AtlasKind, render::AtlasArraySpec};

        let _guard = crate::render::windows::device::gpu_test_lock();
        let (_rt, mut app) = new_app();
        let window = app.create_window(WindowOptions::default());
        app.force_glyph_atlas_extents_for_test(32, 512, crate::paint::atlas::MAX_GLYPH_PAGES);
        app.window_mut(window)
            .expect("窗口存在")
            .enable_offscreen_renderer()
            .expect("offscreen renderer");
        mount_text_grid_for_atlas(&mut app, window, 4, 8);
        app.text_runtime.text_budget_frames = 5;
        let _ = app.frame(window).expect("窗口存在").expect("帧");

        let pages = app.text_runtime.glyph_atlas.page_count();
        assert!(pages >= 2, "前置：多页图集必须按需开页（pages={pages}）");
        let target = AtlasArraySpec {
            page: app.text_runtime.glyph_atlas.page_extent(),
            layers: u32::from(pages),
        };
        let window_state = app.window(window).expect("窗口存在");
        assert!(
            window_state.atlas_page_matches(AtlasKind::Glyph, target),
            "纹理数组必须按页数建立（layers={pages}）"
        );
        for layer in 0..pages {
            assert!(
                window_state.glyph_layer_received(layer),
                "glyph page {layer}/{pages} 必须逐层上传"
            );
        }
    }
}

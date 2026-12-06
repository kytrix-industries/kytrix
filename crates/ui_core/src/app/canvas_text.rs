use std::rc::Rc;

use super::{App, text_pass::TextRuntime};
use crate::{
    error::EngineError,
    math::{LogicalPx, LogicalSize},
    node::id::NodeId,
    paint::{atlas::AtlasKind, canvas::Canvas, primitive::Primitive},
    text::{TextContent, TextDiagnostic, shape::RasterCtx},
    window::{
        WindowId,
        canvas_text::{CanvasTextKey, ResolvedCanvasText, lines_are_live},
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CanvasTextReport {
    pub pending: bool,
}

pub(crate) fn resolve_canvas_text(
    app: &mut App,
    window: WindowId,
) -> Option<Result<CanvasTextReport, EngineError>> {
    let App {
        window_set,
        text_runtime,
        ..
    } = app;
    let windows = &mut window_set.windows;
    let TextRuntime {
        text,
        raster,
        glyph_atlas,
        text_cache,
        ..
    } = text_runtime;
    let target = windows.get_mut(&window)?;
    let scale = target.scale();
    let dpr_bits = scale.factor().to_bits();
    let font_stack_version = text.font_stack_version();
    let nodes: Vec<NodeId> = target.tree().canvas_nodes().to_vec();
    let node_set: ahash::HashSet<NodeId> = nodes.iter().copied().collect();
    target
        .canvas_text_mut()
        .retain(|node, _| node_set.contains(node));

    let mut report = CanvasTextReport::default();
    let mut pass_skipped = 0usize;
    let mut pass_skipped_color = 0usize;
    let generation = glyph_atlas.atlas_epoch();
    let color_generation = glyph_atlas.color_atlas_epoch();
    for node in &nodes {
        let Some(canvas) = target.tree().canvas(*node).cloned() else {
            continue;
        };
        let Some(canvas_generation) = target.tree().canvas_generation(*node) else {
            continue;
        };
        let key = CanvasTextKey {
            canvas_generation,
            font_stack_version,
            dpr_bits,
            atlas_epoch: generation,
            color_atlas_epoch: color_generation,
        };
        if target
            .canvas_text()
            .get(node)
            .is_some_and(|existing| existing.key == key && !existing.pending)
        {
            continue;
        }
        let mut recipes: Vec<TextContent> = Vec::new();
        collect_recipes(&canvas, &mut recipes);
        let mut lines: Vec<Rc<crate::text::ShapedLine>> = Vec::with_capacity(recipes.len());
        let mut skipped = 0usize;
        let mut skipped_color = 0usize;
        for recipe in recipes {
            let (shaped, _hit) = text.shape_cached(&recipe);
            let width = shaped.max_content_size().width;
            let style = crate::text::ResolvedTextStyle::new(&recipe.style, recipe.runs());
            let layout_key = crate::text::keys::LayoutKey::new(
                crate::text::keys::ShapeKey::new(&recipe, text.font_stack_version()),
                width,
                &style,
            );
            let layout = if let Some(cached) = text_cache.get_layout(&layout_key) {
                cached
            } else {
                let layout = std::sync::Arc::new(shaped.layout(width, style.alignment));
                text_cache.insert_layout(layout_key, std::sync::Arc::clone(&layout));
                layout
            };
            let ellipsis = text.ellipsis_for(&style);
            let raster_generation = glyph_atlas.atlas_epoch();
            let mut context = RasterCtx {
                raster,
                glyph_atlas,
                generation: raster_generation,
                scale,
            };
            let mut resolved = match layout.resolve(&mut context) {
                Ok(value) => value,
                Err(error) => return Some(Err(error)),
            };
            let mut budget = crate::text::atlas::RasterBudget::unlimited();
            loop {
                let fill = match layout.raster_fill(&mut context, &mut resolved, &mut budget) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(error)),
                };
                if fill.deferred == 0 {
                    break;
                }
            }
            let stats = context.glyph_atlas.take_stats();
            skipped += stats.skipped;
            skipped_color += stats.skipped_color;
            let emitted =
                match layout.emit(&mut context, &resolved, &style, width, ellipsis.as_deref()) {
                    Ok(value) => value,
                    Err(error) => return Some(Err(error)),
                };
            let mut diagnostics = layout.diagnostics.clone();
            diagnostics.extend(resolved.take_diagnostics());
            text.push_diagnostics(diagnostics);
            lines.push(Rc::new(emitted.line));
        }
        pass_skipped += skipped;
        pass_skipped_color += skipped_color;
        let skipped = skipped + skipped_color;
        if skipped > 0 {
            text.push_diagnostics(vec![TextDiagnostic::AtlasFull { skipped }]);
        }
        let key = CanvasTextKey {
            atlas_epoch: glyph_atlas.atlas_epoch(),
            color_atlas_epoch: glyph_atlas.color_atlas_epoch(),
            ..key
        };
        let atlases = crate::window::canvas_text::GlyphAtlases {
            mono_epoch: glyph_atlas.atlas_epoch(),
            color_epoch: glyph_atlas.color_atlas_epoch(),
        };
        let live = lines_are_live(&lines, atlases);
        let previous_live = target
            .canvas_text()
            .get(node)
            .is_some_and(|existing| lines_are_live(&existing.lines, atlases));
        let pending = skipped > 0 || !live;
        if live || !previous_live {
            target.canvas_text_mut().insert(
                *node,
                ResolvedCanvasText {
                    key,
                    lines,
                    pending,
                },
            );
        } else if let Some(existing) = target.canvas_text_mut().get_mut(node) {
            existing.pending = true;
        }
        let _ = target.tree_mut().mark_paint(*node);
    }
    report.pending = nodes.iter().any(|node| {
        target
            .canvas_text()
            .get(node)
            .is_some_and(|entry| entry.pending)
    });
    let escalated = if report.pending {
        if target.note_canvas_text_pending() {
            target.reset_canvas_text_pending();
            true
        } else {
            false
        }
    } else {
        target.reset_canvas_text_pending();
        false
    };
    if escalated {
        let kind = if pass_skipped_color > pass_skipped {
            AtlasKind::ColorGlyph
        } else {
            AtlasKind::Glyph
        };
        return Some(Err(EngineError::AtlasExhausted { kind }));
    }
    Some(Ok(report))
}

fn collect_recipes(canvas: &Canvas, out: &mut Vec<TextContent>) {
    for primitive in canvas.primitives() {
        match primitive {
            Primitive::Text(text) => out.push(text.content.clone()),
            Primitive::Canvas(inner) => collect_recipes(inner, out),
            _ => {}
        }
    }
}

pub(crate) fn measure_text(
    app: &mut App,
    content: &TextContent,
    max_width: Option<LogicalPx>,
) -> LogicalSize {
    let max_width = match max_width {
        Some(width) if width.is_finite() && width >= LogicalPx::ZERO => Some(width),
        Some(width) => {
            app.text_runtime
                .text
                .push_diagnostics(vec![TextDiagnostic::InvalidMeasureWidth { width }]);
            None
        }
        None => None,
    };
    let (shaped, _hit) = app.text_runtime.text.shape_cached(content);
    let known = taffy::Size {
        width: max_width.map(LogicalPx::value),
        height: None,
    };
    let available = taffy::Size {
        width: max_width.map_or(taffy::AvailableSpace::MaxContent, |width| {
            taffy::AvailableSpace::Definite(width.value())
        }),
        height: taffy::AvailableSpace::MaxContent,
    };
    shaped.measure(known, available)
}

#[cfg(all(test, feature = "test-support"))]
pub(crate) fn resolved_lines(
    app: &App,
    window: WindowId,
    node: NodeId,
) -> Option<Vec<Rc<crate::text::ShapedLine>>> {
    let entries = app.window(window)?.canvas_text().get(&node)?;
    Some(entries.lines.clone())
}
#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::sync::Arc;

    use super::{App, resolved_lines};
    use crate::{
        error::EngineError,
        math::{DevicePixelRatio, LogicalPoint, LogicalRect, LogicalSize, px},
        node::{builder::NodeBuilder, id::NodeId},
        paint::{
            atlas::{AtlasKind, AtlasTile},
            canvas::Canvas,
            color::Color,
            primitive::{CanvasDraw, Primitive},
        },
        test_support::app::TestApp,
        text::{ShapedLine, ShapedTextItem, TextContent, TextDiagnostic, TextStylePatch},
        window::{FrameOutcome, WindowId},
    };

    fn bounds() -> LogicalRect {
        LogicalRect::from_origin_size(LogicalPoint::ZERO, LogicalSize::new(px(200.0), px(100.0)))
    }

    fn styled(color: Color) -> TextStylePatch {
        let mut style = TextStylePatch::new(px(16.0));
        style.color = Some(color);
        style
    }

    fn styled_at(size: f32) -> TextStylePatch {
        let mut style = TextStylePatch::new(px(size));
        style.color = Some(Color::WHITE);
        style
    }

    fn text_canvas(entries: &[(&str, LogicalPoint)]) -> Canvas {
        let mut canvas = Canvas::new(bounds());
        for (text, origin) in entries {
            assert!(
                canvas.push_text(TextContent::new(*text, styled(Color::WHITE)), *origin),
                "non-empty recipes are recorded"
            );
        }
        canvas
    }

    fn mount(app: &mut TestApp, canvas: Canvas) -> NodeId {
        let window = app.window_id();
        let tree = app
            .app_mut()
            .window_mut(window)
            .expect("window exists")
            .tree_mut();
        let root = tree.root();
        NodeBuilder::canvas(canvas)
            .layout_override(bounds())
            .build(tree, root)
            .expect("canvas mounts")
    }

    fn canvas_of(app: &App, window: WindowId, node: NodeId) -> Arc<Canvas> {
        Arc::clone(
            app.window(window)
                .expect("window exists")
                .tree()
                .get(node)
                .expect("canvas node exists")
                .canvas()
                .expect("node is a canvas"),
        )
    }

    fn first_tile(line: &ShapedLine) -> AtlasTile {
        line.lines
            .iter()
            .flat_map(|shaped| shaped.items.iter())
            .find_map(|item| match item {
                ShapedTextItem::GlyphRun(run) => run.quads.first().map(|quad| {
                    quad.positioned(
                        line.scale,
                        line.atlas_generation,
                        line.color_atlas_generation,
                    )
                    .tile
                }),
                ShapedTextItem::InlineBox(_) => None,
            })
            .expect("shaped text carries glyphs")
    }

    fn first_position(line: &ShapedLine) -> LogicalPoint {
        line.lines
            .iter()
            .flat_map(|shaped| shaped.items.iter())
            .find_map(|item| match item {
                ShapedTextItem::GlyphRun(run) => run.quads.first().map(|quad| quad.position()),
                ShapedTextItem::InlineBox(_) => None,
            })
            .expect("shaped text carries glyphs")
    }

    fn glyph_count(line: &ShapedLine) -> usize {
        line.lines
            .iter()
            .flat_map(|shaped| shaped.items.iter())
            .filter_map(|item| match item {
                ShapedTextItem::GlyphRun(run) => Some(run.quads.len()),
                ShapedTextItem::InlineBox(_) => None,
            })
            .sum()
    }

    fn assert_rendered_tiles_live(app: &TestApp, node: NodeId) {
        let Some(rendered) = app.rendered() else {
            return;
        };
        let Some(entry) = rendered.canvases.iter().find(|entry| entry.node == node) else {
            return;
        };
        for primitive in entry.canvas.primitives() {
            let Primitive::GlyphRun(run) = primitive else {
                continue;
            };
            for glyph in &run.glyphs {
                let expected_generation = app
                    .app()
                    .text_runtime
                    .glyph_atlas
                    .page_generation(glyph.tile.atlas, glyph.tile.page);
                assert_eq!(
                    Some(glyph.tile.generation),
                    expected_generation,
                    "a stale glyph tile generation reached the scene"
                );
                assert!(
                    glyph.tile.u0 >= 0.0
                        && glyph.tile.v0 >= 0.0
                        && glyph.tile.u1 <= 1.0
                        && glyph.tile.v1 <= 1.0,
                    "a glyph tile escaped its page: {:?}",
                    glyph.tile
                );
            }
        }
    }
    fn constrain_glyph_atlas(app: &mut TestApp) {
        let app_mut = app.app_mut();
        app_mut.force_glyph_atlas_extents_for_test(32, 512, 1);
        app_mut.block_glyph_atlas_growth_for_test();
        app_mut.wake();
    }

    fn free_glyph_atlas(app: &mut TestApp) {
        let app_mut = app.app_mut();
        app_mut.force_glyph_atlas_extents_for_test(512, 512, crate::paint::atlas::MAX_GLYPH_PAGES);
        app_mut.text_runtime.glyph_atlas.clear();
        app_mut.wake();
    }

    fn constrain_color_atlas(app: &mut TestApp) {
        app.app_mut().force_glyph_atlas_extents_for_test(512, 32, 1);
        app.app_mut().wake();
    }

    fn has_system_fonts(app: &mut TestApp) -> bool {
        app.app_mut().text_runtime.text.family_count() > 0
    }

    fn drain_main(app: &mut TestApp, window: WindowId) -> Result<FrameOutcome, EngineError> {
        let _ = app.app_mut().a11y_take(window);
        app.window().drain()
    }

    fn size_bits(size: LogicalSize) -> (u32, u32) {
        (size.width.value().to_bits(), size.height.value().to_bits())
    }

    #[test]
    fn measure_text_returns_the_unwrapped_size() {
        let mut app = TestApp::new();
        let content = TextContent::new("Hello world", styled(Color::WHITE));
        let size = app.app_mut().measure_text(&content, None);
        assert!(size.width > px(0.0));
        assert!(size.height > px(0.0));
        let empty = app
            .app_mut()
            .measure_text(&TextContent::new("", styled(Color::WHITE)), None);
        assert_eq!(empty, LogicalSize::ZERO, "empty content has no extent");
    }

    #[test]
    fn measure_text_wraps_at_the_requested_width() {
        let mut app = TestApp::new();
        let content = TextContent::new(
            "the quick brown fox jumps over the lazy dog",
            styled(Color::WHITE),
        );
        let single = app.app_mut().measure_text(&content, None);
        let wrapped = app.app_mut().measure_text(&content, Some(px(60.0)));
        assert!(
            wrapped.height > single.height,
            "a narrow measure grows the height"
        );
        assert!(
            wrapped.width <= px(68.0),
            "the wrapped width stays inside the request plus the trailing word"
        );
    }

    #[test]
    fn measure_text_is_bit_identical_at_every_dpr() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let content = TextContent::new("Hello 1234567890", styled(Color::WHITE));
        let mut sizes = Vec::new();
        for factor in [1.0, 1.5, 2.0] {
            app.app_mut()
                .window_mut(window)
                .expect("window exists")
                .set_scale(DevicePixelRatio::new(factor).expect("valid DPR"));
            sizes.push(size_bits(app.app_mut().measure_text(&content, None)));
        }
        assert_eq!(
            sizes[0], sizes[1],
            "logical measurement is independent of the DPR"
        );
        assert_eq!(sizes[0], sizes[2], "1.0x and 2.0x measure identically");
    }

    #[test]
    fn measure_text_treats_invalid_widths_as_max_content() {
        let mut app = TestApp::new();
        let content = TextContent::new("Hello", styled(Color::WHITE));
        let baseline = app.app_mut().measure_text(&content, None);
        for width in [px(-1.0), px(-0.0), px(f32::NAN), px(f32::INFINITY)] {
            let measured = app.app_mut().measure_text(&content, Some(width));
            assert_eq!(
                size_bits(measured),
                size_bits(baseline),
                "invalid max width {width:?} must fall back to max-content"
            );
        }
        assert!(
            app.app().text_diagnostics().iter().any(|diagnostic| matches!(
                diagnostic,
                TextDiagnostic::InvalidMeasureWidth { width } if width.value().is_nan() || width.value() <= 0.0
            )),
            "invalid widths are reported with a typed diagnostic"
        );
    }

    #[test]
    fn canvas_text_does_not_rebuild_on_dpi_change() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(
            &mut app,
            text_canvas(&[("Hello", LogicalPoint::new(px(4.0), px(8.0)))]),
        );
        app.drain().expect("first frame");
        let before_canvas = canvas_of(app.app(), window, node);
        let before_lines = resolved_lines(app.app(), window, node).expect("canvas has resolution");
        assert_eq!(before_lines.len(), 1);
        assert_eq!(before_lines[0].scale, DevicePixelRatio::ONE);
        let before_tile = first_tile(&before_lines[0]);

        app.app_mut()
            .window_mut(window)
            .expect("window exists")
            .set_scale(DevicePixelRatio::new(2.0).expect("2x is valid"));
        let record = app.drain().expect("second frame");
        let repainted_tile = record
            .frame
            .as_ref()
            .expect("the DPI change repaints")
            .canvases
            .iter()
            .find(|entry| entry.node == node)
            .and_then(|entry| {
                entry
                    .canvas
                    .primitives()
                    .iter()
                    .find_map(|primitive| match primitive {
                        Primitive::GlyphRun(run) => run.glyphs.first().map(|glyph| glyph.tile),
                        _ => None,
                    })
            })
            .expect("the repainted canvas draws glyphs");

        let after_canvas = canvas_of(app.app(), window, node);
        assert!(
            Arc::ptr_eq(&before_canvas, &after_canvas),
            "a DPI change must not rebuild the logical canvas"
        );
        let after_lines = resolved_lines(app.app(), window, node).expect("canvas has resolution");
        assert_eq!(
            after_lines[0].scale.factor(),
            2.0,
            "the engine re-rasterized the text at the new DPR"
        );
        assert_ne!(
            first_tile(&after_lines[0]),
            before_tile,
            "the new DPR must land on freshly rasterized glyph tiles"
        );
        assert_eq!(
            repainted_tile,
            first_tile(&after_lines[0]),
            "the frame draws the freshly resolved glyph tiles"
        );
        assert!(
            app.app()
                .glyph_atlases_for_test()
                .line_is_live(&after_lines[0]),
            "the painted line is backed by live atlas tiles"
        );
    }

    #[test]
    fn a_matching_recipe_key_does_not_shape_again() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, text_canvas(&[("Hello", LogicalPoint::ZERO)]));
        app.drain().expect("first frame");
        let shaped = app.app().shape_count_for_test();
        assert!(shaped > 0, "the first frame shapes the recipe");
        let key = app
            .app()
            .window(window)
            .expect("window exists")
            .canvas_text()
            .get(&node)
            .expect("resolution entry")
            .key;

        app.app_mut().text_runtime.text.clear_shape_cache();
        app.app_mut().wake();
        let _ = app.app_mut().a11y_take(window);
        app.drain().expect("second frame");
        assert_eq!(
            app.app().shape_count_for_test(),
            shaped,
            "a matching recipe key must not call parley even with an empty shape cache"
        );
        let entry = app
            .app()
            .window(window)
            .expect("window exists")
            .canvas_text()
            .get(&node)
            .expect("resolution entry");
        assert_eq!(entry.key, key, "the same recipe key is retained");
    }

    #[test]
    fn nested_canvases_resolve_their_own_text_in_paint_order() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let mut inner = Canvas::new(bounds());
        assert!(inner.push_text(
            TextContent::new("Inner", styled(Color::WHITE)),
            LogicalPoint::new(px(5.0), px(7.0)),
        ));
        let mut outer = Canvas::new(bounds());
        assert!(outer.push_text(
            TextContent::new("Outer", styled(Color::WHITE)),
            LogicalPoint::new(px(2.0), px(3.0)),
        ));
        outer.push_primitive(Primitive::Canvas(CanvasDraw::new(Arc::new(inner))));
        let node = mount(&mut app, outer);
        app.drain().expect("frame commits");

        let lines = resolved_lines(app.app(), window, node).expect("canvas has resolution");
        assert_eq!(
            lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>(),
            vec!["Outer", "Inner"],
            "resolution walks the outer recipe before the nested canvas recipe"
        );
        let rendered = {
            let record = app
                .app()
                .window(window)
                .expect("window exists")
                .record()
                .expect("frame record");
            record.frame.clone().expect("the frame rendered")
        };
        let entries: Vec<_> = rendered
            .canvases
            .iter()
            .filter(|entry| entry.node == node)
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "the nested canvas is painted inside the owner"
        );
        let primitives = entries[0].canvas.primitives();
        assert_eq!(primitives.len(), 2);
        let Primitive::GlyphRun(outer_run) = &primitives[0] else {
            panic!("outer text must become a glyph run");
        };
        let Primitive::Canvas(inner_canvas) = &primitives[1] else {
            panic!("nested canvas must stay a canvas primitive");
        };
        let outer_expected = LogicalPoint::new(px(2.0), px(3.0));
        assert_eq!(
            outer_run.glyphs[0].position,
            LogicalPoint::new(
                outer_expected.x + first_position(&lines[0]).x,
                outer_expected.y + first_position(&lines[0]).y
            ),
            "outer glyphs use the outer recipe origin"
        );
        let inner_run = inner_canvas
            .primitives()
            .iter()
            .find_map(|primitive| match primitive {
                Primitive::GlyphRun(run) => Some(run),
                _ => None,
            })
            .expect("nested text becomes a glyph run");
        let inner_expected = LogicalPoint::new(px(5.0), px(7.0));
        assert_eq!(
            inner_run.glyphs[0].position,
            LogicalPoint::new(
                inner_expected.x + first_position(&lines[1]).x,
                inner_expected.y + first_position(&lines[1]).y
            ),
            "nested glyphs use the nested recipe origin"
        );
        assert!(!inner_run.glyphs.is_empty());
    }

    #[test]
    fn changing_the_recipe_reresolves_the_canvas() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, text_canvas(&[("One", LogicalPoint::ZERO)]));
        app.drain().expect("first frame");
        assert_eq!(
            resolved_lines(app.app(), window, node).expect("resolution")[0].text,
            "One"
        );

        let mut next = Canvas::new(bounds());
        assert!(next.push_text(
            TextContent::new("Two", styled(Color::WHITE)),
            LogicalPoint::new(px(1.0), px(2.0))
        ));
        app.app_mut()
            .window_mut(window)
            .expect("window exists")
            .set_canvas(node, next)
            .expect("canvas replaced");
        app.drain().expect("second frame");

        let lines = resolved_lines(app.app(), window, node).expect("resolution");
        assert_eq!(lines[0].text, "Two", "new content is shaped again");
        assert_eq!(
            app.app()
                .window(window)
                .expect("window exists")
                .tree()
                .canvas_generation(node),
            Some(1),
            "replacing the canvas bumps its generation"
        );
    }

    #[test]
    fn a_font_stack_version_change_rerasterizes_canvas_text() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let node = mount(&mut app, text_canvas(&[("Hello", LogicalPoint::ZERO)]));
        app.drain().expect("first frame");
        let before =
            resolved_lines(app.app(), window, node).expect("resolution")[0].font_stack_version;
        let shaped_before = app.app().shape_count_for_test();
        let version = {
            let app_mut = app.app_mut();
            let stack = app_mut.text_runtime.text.font_stack().clone();
            app_mut.text_runtime.text.set_font_stack(stack)
        };
        assert_eq!(version, app.app().text_runtime.text.font_stack_version());
        assert_eq!(
            version,
            before.wrapping_add(1),
            "the test bumps the stack version without touching the atlas"
        );
        app.app_mut().wake();
        let _ = app.app_mut().a11y_take(window);
        app.drain().expect("second frame");
        let lines = resolved_lines(app.app(), window, node).expect("resolution");
        assert_eq!(
            lines[0].font_stack_version, version,
            "a font stack change must re-resolve the canvas text"
        );
        assert!(
            app.app().shape_count_for_test() > shaped_before,
            "the stale shape cache must be replaced by a fresh shaping call"
        );
    }

    #[test]
    fn canvas_text_followups_are_bounded_and_resettable() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let target = app.app_mut().window_mut(window).expect("window exists");
        assert!(target.note_canvas_text_skip());
        assert!(target.note_canvas_text_skip());
        assert!(target.note_canvas_text_skip());
        assert!(
            !target.note_canvas_text_skip(),
            "stale-UV follow-ups stop after bounded attempts"
        );
        target.reset_canvas_text_skip();
        assert!(
            target.note_canvas_text_skip(),
            "a clean paint restores the budget"
        );
        assert!(!target.note_canvas_text_pending());
        assert!(!target.note_canvas_text_pending());
        assert!(
            target.note_canvas_text_pending(),
            "the third consecutive pending resolution frame escalates"
        );
    }

    #[test]
    fn unloaded_canvas_nodes_are_pruned_from_the_resolution_cache() {
        let mut app = TestApp::new();
        let window = app.window_id();
        for _ in 0..3 {
            let node = mount(&mut app, text_canvas(&[("Hello", LogicalPoint::ZERO)]));
            app.drain().expect("mount frame");
            assert_eq!(
                app.app()
                    .window(window)
                    .expect("window exists")
                    .canvas_text()
                    .len(),
                1
            );
            app.app_mut()
                .remove_node(window, node)
                .expect("canvas node removal");
            app.drain().expect("unmount frame");
            assert!(
                app.app()
                    .window(window)
                    .expect("window exists")
                    .canvas_text()
                    .is_empty(),
                "removed canvas nodes must not keep resolved text alive"
            );
        }
    }

    #[test]
    fn new_glyph_tiles_are_present_in_the_first_committed_scene() {
        let mut app = TestApp::new();
        let node = mount(&mut app, text_canvas(&[("Hello", LogicalPoint::ZERO)]));
        let outcome = app.window().drain().expect("frame");
        assert!(matches!(outcome, FrameOutcome::Committed(_)));
        {
            let rendered = app.rendered().expect("the frame rendered");
            let canvas = rendered
                .canvases
                .iter()
                .find(|entry| entry.node == node)
                .expect("the canvas was painted");
            let has_glyphs = canvas.canvas.primitives().iter().any(
                |primitive| matches!(primitive, Primitive::GlyphRun(run) if !run.glyphs.is_empty()),
            );
            assert!(
                has_glyphs,
                "the frame already draws the freshly rasterized glyphs"
            );
            assert!(
                !canvas
                    .canvas
                    .primitives()
                    .iter()
                    .any(|primitive| matches!(primitive, Primitive::Text(_))),
                "no unresolved recipe reaches the scene"
            );
        }
        assert!(matches!(
            app.window().drain().expect("second frame"),
            FrameOutcome::Idle
        ));
    }

    #[cfg(windows)]
    #[test]
    fn canvas_text_pages_are_registered_for_frame_boundary_protection() {
        use crate::paint::atlas::AtlasKind;

        let _guard = crate::render::windows::device::gpu_test_lock();
        let mut app = TestApp::new();
        let window = app.window_id();
        app.app_mut()
            .window_mut(window)
            .expect("window exists")
            .enable_offscreen_renderer()
            .expect("offscreen renderer");
        let _ = mount(&mut app, text_canvas(&[("Hello", LogicalPoint::ZERO)]));
        assert!(matches!(
            app.window().drain().expect("frame"),
            FrameOutcome::Committed(_)
        ));
        let scene = app
            .app()
            .window(window)
            .expect("window exists")
            .published_scene()
            .expect("committed scene");
        assert!(
            !scene.atlas_pages().is_empty(),
            "Canvas 内嵌 GlyphRun 的页必须进入在屏集合"
        );
        assert!(
            scene
                .atlas_pages()
                .iter()
                .any(|page| page.kind().is_glyph()),
            "Canvas 文本必须登记 glyph atlas 页"
        );
        let page = app
            .app()
            .text_runtime
            .glyph_atlas
            .device_page(AtlasKind::Glyph, 0)
            .expect("canvas text opened page 0");
        app.app_mut().text_runtime.begin_frame();
        app.app_mut().text_runtime.begin_frame();
        app.app_mut()
            .text_runtime
            .glyph_atlas
            .request_eviction_for_test();
        let _ = app.window().drain().expect("demand frame");
        assert!(
            app.app().text_runtime.atlas_boundary.candidates.is_empty(),
            "在屏页必须被保护，候选为空"
        );
        assert!(
            app.app().text_runtime.atlas_boundary.evicted.is_none(),
            "在屏页不得被 demand 边界淘汰"
        );
        let after = app
            .app()
            .text_runtime
            .glyph_atlas
            .device_page(AtlasKind::Glyph, 0)
            .expect("page survives");
        assert_eq!(
            after.handle, page.handle,
            "已提交 Scene 中 Canvas 文本引用的页不得被帧边界淘汰"
        );
    }

    #[test]
    fn canvas_text_paints_the_recipe_color() {
        let mut app = TestApp::new();
        let window = app.window_id();
        let red = Color::Srgb {
            r: 1.0,
            g: 0.0,
            b: 0.0,
            alpha: 1.0,
        };
        let mut canvas = Canvas::new(bounds());
        assert!(canvas.push_text(TextContent::new("A", styled(red)), LogicalPoint::ZERO));
        let node = mount(&mut app, canvas);
        app.drain().expect("frame");
        let record = app
            .app()
            .window(window)
            .expect("window exists")
            .record()
            .expect("frame record");
        let rendered = record.frame.as_ref().expect("the frame rendered");
        let color = rendered
            .canvases
            .iter()
            .find(|entry| entry.node == node)
            .and_then(|entry| {
                entry
                    .canvas
                    .primitives()
                    .iter()
                    .find_map(|primitive| match primitive {
                        Primitive::GlyphRun(run) => Some(run.color),
                        _ => None,
                    })
            })
            .expect("the frame draws a glyph run");
        assert_eq!(color, red, "the glyph run keeps the recipe color");
    }

    #[test]
    fn canvas_text_reports_atlas_pressure_and_retries() {
        let mut app = TestApp::new();
        if !has_system_fonts(&mut app) {
            return;
        }
        let window = app.window_id();
        let mut canvas = Canvas::new(bounds());
        assert!(canvas.push_text(
            TextContent::new("ABCDEFGH", styled_at(48.0)),
            LogicalPoint::new(px(0.0), px(0.0)),
        ));
        let node = mount(&mut app, canvas);
        constrain_glyph_atlas(&mut app);
        let _ = app.app_mut().a11y_take(window);
        app.drain().expect("the first pressured frame commits");
        assert_rendered_tiles_live(&app, node);
        assert!(
            app.app()
                .text_diagnostics()
                .iter()
                .any(|diagnostic| matches!(
                    diagnostic,
                    TextDiagnostic::AtlasFull { skipped } if *skipped > 0
                )),
            "atlas pressure is reported: {:?}",
            app.app().text_diagnostics()
        );

        let mut escalated = false;
        for _ in 0..3 {
            match drain_main(&mut app, window) {
                Ok(_) => assert_rendered_tiles_live(&app, node),
                Err(EngineError::AtlasExhausted { kind }) => {
                    assert_eq!(kind, AtlasKind::Glyph);
                    escalated = true;
                    break;
                }
                Err(other) => panic!("unexpected error: {other:?}"),
            }
        }
        assert!(
            escalated,
            "three consecutive retry frames must escalate to AtlasExhausted"
        );

        free_glyph_atlas(&mut app);
        drain_main(&mut app, window).expect("a recovered frame commits");
        assert_rendered_tiles_live(&app, node);
        let lines = resolved_lines(app.app(), window, node).expect("canvas has resolution");
        let drawn: usize = lines.iter().map(|line| glyph_count(line)).sum();
        assert!(drawn >= 8, "capacity recovery draws every glyph: {drawn}");
        assert!(
            lines
                .iter()
                .all(|line| { app.app().glyph_atlases_for_test().line_is_live(line) }),
            "the recovered frame resolves to live tiles"
        );
    }

    #[test]
    fn canvas_text_reports_color_atlas_exhaustion_with_the_real_kind() {
        let mut app = TestApp::new();
        if !has_system_fonts(&mut app) {
            return;
        }
        if crate::text::raster::probe_emoji_font().is_none() {
            eprintln!("skip: no color emoji font available on this device");
            return;
        }
        let window = app.window_id();
        let mut canvas = Canvas::new(bounds());
        assert!(canvas.push_text(
            TextContent::new("\u{1F30D}\u{1F468}", styled_at(16.0)),
            LogicalPoint::ZERO,
        ));
        mount(&mut app, canvas);
        constrain_color_atlas(&mut app);
        let _ = app.app_mut().a11y_take(window);
        app.window()
            .drain()
            .expect("the first pressured frame commits");
        assert!(
            app.app()
                .text_diagnostics()
                .iter()
                .any(|diagnostic| matches!(
                    diagnostic,
                    TextDiagnostic::AtlasFull { skipped } if *skipped > 0
                )),
            "彩色图集压力必须被诊断：{:?}",
            app.app().text_diagnostics()
        );

        let mut escalated = None;
        for _ in 0..3 {
            match drain_main(&mut app, window) {
                Ok(_) => {}
                Err(EngineError::AtlasExhausted { kind }) => {
                    escalated = Some(kind);
                    break;
                }
                Err(other) => panic!("unexpected error: {other:?}"),
            }
        }
        assert_eq!(
            escalated,
            Some(AtlasKind::ColorGlyph),
            "彩色图集耗尽必须按实际图集类型上报（不是恒为 Glyph）"
        );
    }

    #[test]
    fn canvas_text_retries_are_counted_per_frame_not_per_canvas() {
        let mut app = TestApp::new();
        if !has_system_fonts(&mut app) {
            return;
        }
        let window = app.window_id();
        let mut nodes = Vec::new();
        for text in ["ABCDEFGH", "IJKLMNOP"] {
            let mut canvas = Canvas::new(bounds());
            assert!(canvas.push_text(TextContent::new(text, styled_at(48.0)), LogicalPoint::ZERO));
            nodes.push(mount(&mut app, canvas));
        }
        constrain_glyph_atlas(&mut app);
        let _ = app.app_mut().a11y_take(window);
        app.drain().expect("the first pressured frame commits");
        for node in &nodes {
            assert_rendered_tiles_live(&app, *node);
        }
        assert!(
            drain_main(&mut app, window).is_ok(),
            "two pending canvases in one frame count as one retry frame"
        );
        match drain_main(&mut app, window) {
            Err(EngineError::AtlasExhausted { kind }) => assert_eq!(kind, AtlasKind::Glyph),
            other => panic!("the third retry frame must escalate: {other:?}"),
        }
    }

    #[test]
    fn a_clean_frame_resets_the_canvas_text_retry_budget() {
        let mut app = TestApp::new();
        if !has_system_fonts(&mut app) {
            return;
        }
        let window = app.window_id();
        let mut canvas = Canvas::new(bounds());
        assert!(canvas.push_text(
            TextContent::new("ABCDEFGH", styled_at(48.0)),
            LogicalPoint::ZERO
        ));
        mount(&mut app, canvas);
        constrain_glyph_atlas(&mut app);
        let _ = app.app_mut().a11y_take(window);
        app.drain().expect("first pressured frame");
        free_glyph_atlas(&mut app);
        drain_main(&mut app, window).expect("clean frame after freeing capacity");
        constrain_glyph_atlas(&mut app);
        for _ in 0..2 {
            match drain_main(&mut app, window) {
                Ok(_) => {}
                Err(other) => panic!("the budget must have been reset: {other:?}"),
            }
        }
        match drain_main(&mut app, window) {
            Err(EngineError::AtlasExhausted { kind }) => assert_eq!(kind, AtlasKind::Glyph),
            other => panic!("three fresh retry frames must escalate: {other:?}"),
        }
    }
}

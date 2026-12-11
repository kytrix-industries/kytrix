use std::{
    mem::{align_of, offset_of, size_of},
    rc::Rc,
    sync::Arc,
};

use bytes::Bytes;
use proptest::prelude::*;
use ui_core::{
    animation::{GpuMotionSlot, MotionTable, NodeMotionSnapshot},
    chart::{
        BarInstance, ChartContent, ChartStore, ColoredMesh, ColoredVertex, DiscInstance,
        GpuChartVertex, PolylineLayer, TessellatedChart,
    },
    color::Color,
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
    resources::{DecodedImage, ParsedSvg, ResourceManager, decode_image_bytes},
    scene::{
        BackdropBlurItem, BatchPlan, DisplayList, EffectQuad, GpuClipEntry, RenderBatch, TexQuad,
        TexSource,
    },
    style::{Clip, LayoutStyle, VisualStyle},
    text::shaper::{TextContent, TextStyle},
    tree::{NodeKind, TextNodeId},
};

#[test]
fn static_wgsl_rust_abi_layout_proof() {
    assert_eq!(size_of::<GpuClipEntry>(), 48);
    assert_eq!(align_of::<GpuClipEntry>(), 4);
    assert_eq!(offset_of!(GpuClipEntry, rect), 0);
    assert_eq!(offset_of!(GpuClipEntry, radii), 16);
    assert_eq!(offset_of!(GpuClipEntry, parent), 32);
    assert_eq!(offset_of!(GpuClipEntry, motion_id), 36);

    assert_eq!(size_of::<GpuMotionSlot>(), 80);
    assert_eq!(offset_of!(GpuMotionSlot, affine_row0), 0);
    assert_eq!(offset_of!(GpuMotionSlot, affine_row1), 16);
    assert_eq!(offset_of!(GpuMotionSlot, color_override), 32);
    assert_eq!(offset_of!(GpuMotionSlot, border_override), 48);
    assert_eq!(offset_of!(GpuMotionSlot, params), 64);

    assert_eq!(size_of::<EffectQuad>(), 240);
    assert_eq!(offset_of!(EffectQuad, rect), 0);
    assert_eq!(offset_of!(EffectQuad, radii), 16);
    assert_eq!(offset_of!(EffectQuad, fills), 32);
    assert_eq!(offset_of!(EffectQuad, border_shadow), 64);
    assert_eq!(offset_of!(EffectQuad, rim), 128);
    assert_eq!(offset_of!(EffectQuad, metrics), 192);
    assert_eq!(offset_of!(EffectQuad, meta), 216);

    assert_eq!(size_of::<TexQuad>(), 80);
    assert_eq!(offset_of!(TexQuad, rect), 0);
    assert_eq!(offset_of!(TexQuad, uv), 16);
    assert_eq!(offset_of!(TexQuad, color), 32);
    assert_eq!(offset_of!(TexQuad, radii), 48);
    assert_eq!(offset_of!(TexQuad, meta), 64);

    assert_eq!(size_of::<BackdropBlurItem>(), 48);
    assert_eq!(size_of::<GpuChartVertex>(), 32);
    assert_eq!(offset_of!(GpuChartVertex, pos), 0);
    assert_eq!(offset_of!(GpuChartVertex, color), 8);
    assert_eq!(offset_of!(GpuChartVertex, aa_coord), 24);
    assert_eq!(offset_of!(GpuChartVertex, aa_feather), 28);
}

#[test]
fn svg_vs_png_semitransparent_premul_parity_and_resource_dedupe() {
    for alpha in [64u8, 128u8, 191u8, 255u8] {
        let mut png_bytes = Vec::new();
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([220, 80, 40, alpha]));
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let png_dec = decode_image_bytes(&png_bytes).unwrap();
        let af = alpha as f32 / 255.0;
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\" fill=\"rgb(220,80,40)\" fill-opacity=\"{af:.6}\"/></svg>"
        );
        let svg_dec = ParsedSvg::parse(svg.as_bytes())
            .unwrap()
            .rasterize(8, 8)
            .unwrap();
        for i in 0..png_dec.pixels.len() {
            assert!(
                png_dec.pixels[i].abs_diff(svg_dec.pixels[i]) <= 1,
                "alpha={alpha} byte={i} png={} svg={}",
                png_dec.pixels[i],
                svg_dec.pixels[i]
            );
        }
    }

    let bad = DecodedImage::from_premul_rgba8(10, 10, Bytes::from_static(&[1, 2, 3]));
    assert_eq!((bad.width, bad.height, bad.pixels.len()), (0, 0, 0));

    let mut rm = ResourceManager::new(1024);
    let raw = Bytes::from(vec![255u8; 16]);
    let id_4x1 = rm.register_decoded_image(DecodedImage::from_premul_rgba8(4, 1, raw.clone()));
    let id_2x2 = rm.register_decoded_image(DecodedImage::from_premul_rgba8(2, 2, raw));
    assert_ne!(id_4x1, id_2x2);
}

#[test]
fn zero_size_clip_blocks_all_pixels_and_multi_window_shared_atlas_renders() {
    let mut app = HeadlessApp::new(HeadlessBackend::WgpuSoftware);
    let w1 = app
        .create_window(
            "win1",
            LogicalSize::new(px(160.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    let w2 = app
        .create_window(
            "win2",
            LogicalSize::new(px(160.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (t1, t2) = {
        let win1 = app.window_mut(w1).unwrap();
        win1.clear_color = Color::BLACK;
        let r1 = win1.tree.root();
        let zclip = win1
            .tree
            .create_node(
                r1,
                NodeKind::Box,
                Rc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(10.3), px(10.3))
                        .size(px(0.0), px(20.0))
                        .clip(Clip::Bounds),
                ),
                VisualStyle::default_arc(),
            )
            .unwrap();
        win1.tree
            .create_node(
                zclip,
                NodeKind::Box,
                Rc::new(LayoutStyle::default().size(px(40.0), px(40.0))),
                Arc::new(VisualStyle::default().with_background(Color::WHITE)),
            )
            .unwrap();
        let tn1 = win1
            .tree
            .create_node(
                r1,
                NodeKind::Text(TextNodeId(1)),
                Rc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(8.0), px(36.0)),
                ),
                VisualStyle::default_arc(),
            )
            .unwrap();
        win1.texts.set(
            tn1,
            TextContent::styled("Hello", TextStyle::default().with_color(Color::WHITE)),
        );

        let win2 = app.window_mut(w2).unwrap();
        win2.clear_color = Color::BLACK;
        let r2 = win2.tree.root();
        let tn2 = win2
            .tree
            .create_node(
                r2,
                NodeKind::Text(TextNodeId(2)),
                Rc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(8.0), px(36.0)),
                ),
                VisualStyle::default_arc(),
            )
            .unwrap();
        win2.texts.set(
            tn2,
            TextContent::styled("Hello", TextStyle::default().with_color(Color::WHITE)),
        );
        (tn1, tn2)
    };

    app.step_window(w1, 16.0).unwrap();
    let img1 = app.readback(w1).unwrap();
    for y in 8..32u32 {
        for x in 8..50u32 {
            assert_eq!(img1.pixel_at(x, y)[0], 0);
        }
    }
    app.step_window(w2, 16.0).unwrap();

    app.window_mut(w1).unwrap().texts.set(
        t1,
        TextContent::styled("World89", TextStyle::default().with_color(Color::WHITE)),
    );
    app.window_mut(w1).unwrap().mark_scene_dirty();
    app.step_window(w1, 16.0).unwrap();

    app.window_mut(w2).unwrap().texts.set(
        t2,
        TextContent::styled("World89", TextStyle::default().with_color(Color::WHITE)),
    );
    app.window_mut(w2).unwrap().mark_scene_dirty();
    app.step_window(w2, 16.0).unwrap();
    let img2 = app.readback(w2).unwrap();
    let lit = img2
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0] > 40)
        .count();
    assert!(
        lit > 40,
        "window 2 must render newly rasterized glyphs, lit={lit}"
    );
}

#[test]
fn warp_vs_auto_visual_parity() {
    let render = |backend| {
        let mut app = HeadlessApp::new(backend);
        let win = app
            .create_window(
                "parity",
                LogicalSize::new(px(160.0), px(96.0)),
                ScaleFactor::new(1.25),
            )
            .unwrap();
        {
            let w = app.window_mut(win).unwrap();
            let root = w.tree.root();
            w.tree
                .create_node(
                    root,
                    NodeKind::Box,
                    Rc::new(
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px(12.0), px(12.0))
                            .size(px(120.0), px(60.0)),
                    ),
                    Arc::new(
                        VisualStyle::default()
                            .with_background(Color::hex(0x283040))
                            .with_border(px(1.0), Color::hex(0x60A5FA))
                            .with_radius(px(8.0)),
                    ),
                )
                .unwrap();
        }
        app.step_window(win, 16.0).unwrap();
        app.readback(win).unwrap()
    };
    let sw = render(HeadlessBackend::WgpuSoftware);
    let auto = render(HeadlessBackend::WgpuAuto);
    let diff = sw.diff(&auto, 2).unwrap();
    assert!(diff.differing_ratio() < 0.01, "diff={diff:?}");
}

#[derive(Clone, Debug)]
enum PrimSpec {
    Quad {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        shadow: f32,
        moved: bool,
    },
    Tex {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        page: u16,
    },
}

fn arb_prim() -> impl Strategy<Value = PrimSpec> {
    prop_oneof![
        (
            0.0f32..180.0,
            0.0f32..180.0,
            4.0f32..40.0,
            4.0f32..40.0,
            prop_oneof![Just(0.0f32), Just(6.0f32), Just(f32::NAN)],
            any::<bool>()
        )
            .prop_map(|(x, y, w, h, shadow, moved)| PrimSpec::Quad {
                x,
                y,
                w,
                h,
                shadow,
                moved
            }),
        (
            0.0f32..180.0,
            0.0f32..180.0,
            4.0f32..32.0,
            4.0f32..32.0,
            0u16..3u16
        )
            .prop_map(|(x, y, w, h, page)| PrimSpec::Tex { x, y, w, h, page }),
    ]
}

fn rect_overlaps(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

proptest! {
    #[test]
    fn prop_batch_plan_painters_algorithm_order_proof(
        prims in prop::collection::vec(arb_prim(), 1..48),
    ) {
        let mut app = ui_core::app::App::new();
        let wid = app.create_window("bp", LogicalSize::new(px(256.0), px(256.0)), ScaleFactor::ONE);
        let root = app.window(wid).unwrap().tree.root();
        let mut motion = MotionTable::new();
        let (moved_slot, _) = motion.bind_node_with_parent(
            root,
            0,
            Vec2::ZERO,
            1.0,
            NodeMotionSnapshot {
                translate: Vec2::new(60.0, 0.0),
                ..NodeMotionSnapshot::IDENTITY
            },
        );

        let mut dl = DisplayList::new();
        dl.reset([256, 256], Color::BLACK);
        let mut footprints: Vec<[f32; 4]> = Vec::new();
        for (idx, p) in prims.iter().enumerate() {
            let tag = idx as u32 + 1;
            match *p {
                PrimSpec::Quad { x, y, w, h, shadow, moved } => {
                    let mid = if moved { moved_slot } else { 0 };
                    let mut q = EffectQuad::solid([x, y, w, h], [0.0; 4], [1.0; 4], 0, mid);
                    q.meta[4] = tag;
                    let pad = if shadow != 0.0 {
                        q.meta[3] = 1;
                        q.metrics[1] = shadow;
                        let sb = if shadow.is_finite() && shadow > 0.0 { shadow } else { 0.0 };
                        (sb * 2.5 + 2.0).max(2.0)
                    } else {
                        1.0
                    };
                    let dx = if moved { 60.0 } else { 0.0 };
                    footprints.push([x - pad + dx, y - pad, w + pad * 2.0, h + pad * 2.0]);
                    dl.emit_quad(q);
                }
                PrimSpec::Tex { x, y, w, h, page } => {
                    let q = TexQuad {
                        rect: [x, y, w, h],
                        uv: [0.0, 0.0, 1.0, 1.0],
                        color: [1.0; 4],
                        radii: [0.0; 4],
                        meta: [0, 0, TexQuad::MODE_MASK, tag],
                    };
                    footprints.push([x, y, w, h]);
                    dl.emit_tex_quad(q, TexSource::Atlas(page));
                }
            }
        }

        let mut plan = BatchPlan::default();
        plan.rebuild(&dl, Some(&motion));
        let mut out_order = Vec::new();
        for b in &plan.batches {
            match *b {
                RenderBatch::Quads { start, count } => {
                    for q in &plan.quads[start as usize..(start + count) as usize] {
                        out_order.push(q.meta[4] as usize - 1);
                    }
                }
                RenderBatch::TexQuads { start, count, .. } => {
                    for q in &plan.tex_quads[start as usize..(start + count) as usize] {
                        out_order.push(q.meta[3] as usize - 1);
                    }
                }
                _ => {}
            }
        }
        prop_assert_eq!(out_order.len(), footprints.len());
        let mut pos_in_plan = vec![0usize; footprints.len()];
        for (rank, &orig_idx) in out_order.iter().enumerate() {
            pos_in_plan[orig_idx] = rank;
        }
        for i in 0..footprints.len() {
            for j in (i + 1)..footprints.len() {
                if rect_overlaps(footprints[i], footprints[j]) {
                    prop_assert!(
                        pos_in_plan[i] < pos_in_plan[j],
                        "painter's order violated for overlapping pair ({i}, {j})"
                    );
                }
            }
        }
    }

    #[test]
    fn prop_chart_tessellation_bounded_and_valid_indices(
        x0 in prop_oneof![0.0f32..500.0f32, Just(67_108_864.0f32), Just(f32::NAN)],
        dx in prop_oneof![0.0f32..200.0f32, Just(1e8f32)],
        dash in prop_oneof![0.0f32..20.0f32, Just(1e-10f32), Just(f32::NAN)],
        gap in prop_oneof![0.0f32..20.0f32, Just(1e-10f32), Just(f32::INFINITY)],
        closed in any::<bool>(),
        bad_idx in prop::collection::vec(0u32..20u32, 0..18),
    ) {
        let mut content = ChartContent::new();
        content.push_bars(vec![BarInstance::candle(x0, 6.0, 10.0, 20.0, 5.0, 25.0, Color::WHITE).with_glow(4.0, 0.5)]);
        let mut pl = PolylineLayer::new(
            vec![
                LogicalPoint::new(px(x0), px(10.0)),
                LogicalPoint::new(px(x0 + dx), px(10.0)),
                LogicalPoint::new(px(x0 + dx), px(30.0)),
            ],
            px(1.5),
            Color::hex(0x60A5FA),
        )
        .closed(closed);
        pl = pl.with_dash(dash, gap);
        content.push_polyline(pl);
        content.layers.push(ui_core::chart::ChartLayer::Discs(vec![
            DiscInstance::new(LogicalPoint::new(px(x0), px(20.0)), 4.0, Color::WHITE).with_glow(3.0, 0.4),
        ]));
        content.push_mesh(ColoredMesh {
            vertices: vec![
                ColoredVertex::new(0.0, 0.0, Color::WHITE),
                ColoredVertex::new(10.0, 0.0, Color::WHITE),
                ColoredVertex::new(5.0, 10.0, Color::WHITE),
            ],
            indices: bad_idx,
        });
        let mut tess = TessellatedChart::default();
        tess.build_from_content(&content, LogicalPoint::ZERO, ScaleFactor::new(1.25));
        prop_assert_eq!(tess.indices.len() % 3, 0);
        for &idx in &tess.indices {
            prop_assert!((idx as usize) < tess.vertices.len());
        }
        for v in &tess.vertices {
            prop_assert!(v.pos[0].is_finite() && v.pos[1].is_finite());
            prop_assert!(v.color.iter().all(|c| c.is_finite()));
            prop_assert!(v.aa_coord.is_finite() && v.aa_feather.is_finite());
        }
        let mut store = ChartStore::default();
        let mut app = ui_core::app::App::new();
        let wid = app.create_window("cs", LogicalSize::new(px(100.0), px(100.0)), ScaleFactor::ONE);
        let root = app.window(wid).unwrap().tree.root();
        store.set(root, content);
        let got = store.get_or_tessellate(root, LogicalPoint::ZERO, ScaleFactor::ONE);
        prop_assert!(got.is_some());
        store.remove(root);
        prop_assert!(store.get(root).is_none());
    }
}

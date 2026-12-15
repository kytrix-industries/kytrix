use std::{
    mem::{align_of, offset_of, size_of},
    rc::Rc,
    sync::Arc,
};

use bytes::Bytes;
use image::ImageEncoder;
use moxcms::ColorProfile;
use proptest::prelude::*;

use crate::{
    animation::{
        AnalyticSpring, AnimationTimeline, AnimationValue, Easing, GpuMotionSlot, MotionTable,
        NodeMotionSnapshot, PropertyKind, RepeatMode, SpringConfig, TransitionCurve,
    },
    app::App,
    chart::{
        ActiveBarGlow, ActiveBarGlowShape, BarInstance, ChartContent, ChartLayer, ChartStore,
        ColoredMesh, ColoredVertex, DiscInstance, GpuChartGlow, GpuChartVertex, PolylineLayer,
        TessellatedChart,
    },
    color::Color,
    event::{KeyCode, Modifiers},
    headless::{HeadlessApp, HeadlessBackend},
    math::{Affine2D, LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
    resources::{
        DecodedImage, ImageContent, ImageFit, ParsedSvg, ResourceId, ResourceManager,
        decode_image_bytes,
    },
    scene::{
        BackdropBlurItem, BatchPlan, ChartDrawItem, DisplayList, EffectQuad, GpuClipEntry,
        RenderBatch, TexQuad, TexSource,
    },
    style::{Clip, LayoutStyle, ShadowStyle, TransformStyle, VisualStyle},
    text::{
        edit::TextEditor,
        shaper::{TextAlign, TextContent, TextStyle},
    },
    tree::{ChartNodeId, FocusPolicy, ImageNodeId, NodeKind, TextNodeId},
};

#[test]
fn static_wgsl_rust_abi_layout_proof() {
    assert_eq!(size_of::<GpuClipEntry>(), 48);
    assert_eq!(align_of::<GpuClipEntry>(), 4);
    assert_eq!(offset_of!(GpuClipEntry, rect), 0);
    assert_eq!(offset_of!(GpuClipEntry, radii), 16);
    assert_eq!(offset_of!(GpuClipEntry, parent), 32);
    assert_eq!(offset_of!(GpuClipEntry, motion_id), 36);

    assert_eq!(size_of::<GpuMotionSlot>(), 96);
    assert_eq!(offset_of!(GpuMotionSlot, affine_row0), 0);
    assert_eq!(offset_of!(GpuMotionSlot, affine_row1), 16);
    assert_eq!(offset_of!(GpuMotionSlot, color_override), 32);
    assert_eq!(offset_of!(GpuMotionSlot, border_override), 48);
    assert_eq!(offset_of!(GpuMotionSlot, rect_override), 64);
    assert_eq!(offset_of!(GpuMotionSlot, params), 80);

    assert_eq!(size_of::<EffectQuad>(), 144);
    assert_eq!(offset_of!(EffectQuad, rect), 0);
    assert_eq!(offset_of!(EffectQuad, radii), 16);
    assert_eq!(offset_of!(EffectQuad, fills), 32);
    assert_eq!(offset_of!(EffectQuad, border_shadow), 64);
    assert_eq!(offset_of!(EffectQuad, metrics), 96);
    assert_eq!(offset_of!(EffectQuad, meta), 120);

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

    assert_eq!(size_of::<GpuChartGlow>(), 112);
    assert_eq!(align_of::<GpuChartGlow>(), 4);
    assert_eq!(offset_of!(GpuChartGlow, bounds), 0);
    assert_eq!(offset_of!(GpuChartGlow, color), 16);
    assert_eq!(offset_of!(GpuChartGlow, geom_a), 32);
    assert_eq!(offset_of!(GpuChartGlow, geom_b), 48);
    assert_eq!(offset_of!(GpuChartGlow, geom_c), 64);
    assert_eq!(offset_of!(GpuChartGlow, falloff), 80);
    assert_eq!(offset_of!(GpuChartGlow, kind), 96);
    assert_eq!(offset_of!(GpuChartGlow, clip_id), 100);
    assert_eq!(offset_of!(GpuChartGlow, motion_id), 104);
    assert_eq!(offset_of!(GpuChartGlow, max_r), 108);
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

    let bad = DecodedImage::from_linear_premul_srgba8(10, 10, Bytes::from_static(&[1, 2, 3]));
    assert_eq!((bad.width, bad.height, bad.pixels.len()), (0, 0, 0));

    let mut rm = ResourceManager::new(1024);
    let raw = Bytes::from(vec![255u8; 16]);
    let id_4x1 =
        rm.register_decoded_image(DecodedImage::from_linear_premul_srgba8(4, 1, raw.clone()));
    let id_2x2 = rm.register_decoded_image(DecodedImage::from_linear_premul_srgba8(2, 2, raw));
    assert_ne!(id_4x1, id_2x2);
}

#[test]
fn zero_size_clip_blocks_all_pixels_and_multi_window_shared_atlas_renders() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
        win1.set_clear_color(Color::BLACK);
        let r1 = win1.root();
        let zclip = win1
            .create_box(
                r1,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.3), px(10.3))
                    .size(px(0.0), px(20.0))
                    .clip(Clip::Bounds),
                VisualStyle::default(),
            )
            .unwrap();
        win1.create_box(
            zclip,
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default().with_background(Color::WHITE),
        )
        .unwrap();
        let tn1 = win1
            .create_text(
                r1,
                TextNodeId(1),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(8.0), px(36.0)),
                VisualStyle::default(),
                TextContent::styled("Hello", TextStyle::default().with_color(Color::WHITE)),
            )
            .unwrap();

        let win2 = app.window_mut(w2).unwrap();
        win2.set_clear_color(Color::BLACK);
        let r2 = win2.root();
        let tn2 = win2
            .create_text(
                r2,
                TextNodeId(2),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(8.0), px(36.0)),
                VisualStyle::default(),
                TextContent::styled("Hello", TextStyle::default().with_color(Color::WHITE)),
            )
            .unwrap();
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

    app.window_mut(w1).unwrap().set_text_content(
        t1,
        TextContent::styled("World89", TextStyle::default().with_color(Color::WHITE)),
    );
    app.window_mut(w1).unwrap().mark_scene_dirty();
    app.step_window(w1, 16.0).unwrap();

    app.window_mut(w2).unwrap().set_text_content(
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
        let win = app.create_window(
            "parity",
            LogicalSize::new(px(160.0), px(96.0)),
            ScaleFactor::new(1.25),
        )?;
        {
            let w = app.window_mut(win).unwrap();
            let root = w.root();
            w.create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(12.0), px(12.0))
                    .size(px(120.0), px(60.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x283040))
                    .with_border(px(1.0), Color::hex(0x60A5FA))
                    .with_radius(px(8.0)),
            )
            .unwrap();
        }
        app.step_window(win, 16.0)?;
        app.readback(win)
    };
    let auto = render(HeadlessBackend::Auto).unwrap();
    if let Ok(sw) = render(HeadlessBackend::Software) {
        let diff = sw.diff(&auto, 2).unwrap();
        assert!(diff.differing_ratio() < 0.01, "diff={diff:?}");
    }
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
        let mut app = App::new();
        let wid = app.create_window("bp", LogicalSize::new(px(256.0), px(256.0)), ScaleFactor::ONE);
        let root = app.window(wid).unwrap().root();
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
        content.push_bars(vec![
            BarInstance::candle(x0, 6.0, 10.0, 20.0, 5.0, 25.0, Color::WHITE).with_glow(4.0, 0.5),
            BarInstance::hollow_candle(x0 + 10.0, 8.0, 20.0, 10.0, 4.0, 26.0, 1.5, Color::hex(0x16B882)),
            BarInstance::hollow_candle(x0 + 20.0, 2.0, 15.0, 15.0, 12.0, 18.0, 1.5, Color::hex(0x16B882)),
            BarInstance::ohlc_bar(x0 + 30.0, 8.0, 18.0, 12.0, 5.0, 25.0, 1.5, Color::hex(0xE05A5A)),
            BarInstance::ohlc_bar(x0 + 40.0, 1.0, 15.0, 15.0, 15.0, 15.0, 1.5, Color::hex(0xE05A5A)),
        ]);
        content.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SolidCandle {
                x_center: x0,
                body_width: 6.0,
                open_y: 10.0,
                close_y: 20.0,
                wick_width: 1.0,
                wick_top: 5.0,
                wick_bottom: 25.0,
            },
            color: Color::hex(0x16B882),
            inner_sigma: 2.6,
            outer_sigma: 10.5,
            inner_alpha: 0.22,
            outer_alpha: 0.11,
        });
        content.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::HollowCandle {
                x_center: x0 + 10.0,
                body_width: 8.0,
                open_y: 20.0,
                close_y: 10.0,
                wick_width: 1.0,
                wick_top: 4.0,
                wick_bottom: 26.0,
                stroke_width: 1.5,
            },
            color: Color::hex(0x16B882),
            inner_sigma: 2.6,
            outer_sigma: 10.5,
            inner_alpha: 0.22,
            outer_alpha: 0.11,
        });
        content.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::OhlcBar {
                x_center: x0 + 30.0,
                body_width: 8.0,
                open_y: 18.0,
                close_y: 12.0,
                wick_top: 5.0,
                wick_bottom: 25.0,
                stroke_width: 1.5,
            },
            color: Color::hex(0xE05A5A),
            inner_sigma: 2.6,
            outer_sigma: 10.5,
            inner_alpha: 0.22,
            outer_alpha: 0.11,
        });
        content.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SegmentTip {
                tip: LogicalPoint::new(px(x0 + dx), px(20.0)),
                tip_radius: 2.5,
                stroke_width: 1.5,
                seg1_start: Some(LogicalPoint::new(px(x0), px(15.0))),
                seg2_start: Some(LogicalPoint::new(px(x0), px(28.0))),
            },
            color: Color::hex(0xDDD6C7),
            inner_sigma: 3.2,
            outer_sigma: 12.0,
            inner_alpha: 0.34,
            outer_alpha: 0.14,
        });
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
        content.layers.push(ChartLayer::Discs(vec![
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
        for g in &tess.glows {
            prop_assert!(g.bounds.iter().all(|f| f.is_finite()));
            prop_assert!(g.bounds[2] > 0.0 && g.bounds[3] > 0.0);
            prop_assert!(g.color.iter().all(|f| f.is_finite()));
            prop_assert!(g.geom_a.iter().all(|f| f.is_finite()));
            prop_assert!(g.geom_b.iter().all(|f| f.is_finite()));
            prop_assert!(g.geom_c.iter().all(|f| f.is_finite()));
            prop_assert!(g.falloff.iter().all(|f| f.is_finite()));
            prop_assert!(g.max_r.is_finite() && g.max_r > 0.0);
        }
        let mut store = ChartStore::default();
        let mut app = App::new();
        let wid = app.create_window("cs", LogicalSize::new(px(100.0), px(100.0)), ScaleFactor::ONE);
        let root = app.window(wid).unwrap().root();
        store.set(root, content);
        let got = store.get_or_tessellate(root, LogicalPoint::ZERO, ScaleFactor::ONE);
        prop_assert!(got.is_some());
        store.remove(root);
        prop_assert!(store.get(root).is_none());
    }
}

#[test]
fn animation_spring_critical_bezier_bisect_timeline_and_motion_table() {
    assert_eq!(SpringConfig::default(), SpringConfig::SNAPPY);

    let nan_sp = AnalyticSpring::new(SpringConfig::SNAPPY, f64::NAN, 10.0, f64::INFINITY);
    assert!(nan_sp.sample(0.05).0.is_finite());

    let crit = AnalyticSpring::new(SpringConfig::new(100.0, 20.0, 1.0), 0.0, 100.0, 10.0);
    assert!(crit.settle_duration() > 0.0);
    let (cv, cvel) = crit.sample(0.1);
    assert!(cv.is_finite() && cvel.is_finite());

    let over = AnalyticSpring::new(SpringConfig::new(100.0, 40.0, 1.0), 0.0, 100.0, 0.0);
    assert!(over.settle_duration() > 0.0);
    let (ov_p, ov_v) = over.sample(0.1);
    assert!(ov_p.is_finite() && ov_v.is_finite());

    let settled_now = AnalyticSpring::new(SpringConfig::SNAPPY, 5.0, 5.0, 0.0);
    assert_eq!(settled_now.settle_duration(), 0.0);
    let high_vel = AnalyticSpring::new(SpringConfig::new(1e8, 100.0, 1.0), 0.0, 0.0, 1.0);
    assert!(high_vel.settle_duration() > 0.0);

    let bisect_v = Easing::CubicBezier(0.0, 0.0, 0.0, 1.0).eval(5e-4);
    assert!(bisect_v.is_finite() && bisect_v > 0.0);
    let ease = Easing::CubicBezier(0.25, 0.1, 0.25, 1.0);
    assert_eq!(ease.eval(0.0), 0.0);
    assert_eq!(ease.eval(1.0), 1.0);
    assert!(ease.eval(0.5).is_finite());

    assert_eq!(AnimationValue::Color(Color::WHITE).as_scalar(), 1.0);
    assert_eq!(AnimationValue::Color(Color::WHITE).as_color(), Color::WHITE);
    assert_eq!(
        AnimationValue::Scalar(0.5).as_color(),
        Color::srgb(0.5, 0.5, 0.5, 1.0)
    );

    let mut app = App::new();
    let wid = app.create_window(
        "anim-cov",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let root = app.window(wid).unwrap().root();
    let n2 = app
        .window_mut(wid)
        .unwrap()
        .create_box(root, LayoutStyle::default(), VisualStyle::default())
        .unwrap();

    let mut tl = AnimationTimeline::new();
    tl.sync_clock(f64::NAN);
    assert!(!tl.has_any_for(root));
    assert_eq!(tl.advance(f64::NAN), 0);

    let h_delay = tl.start_scalar(
        Some(root),
        PropertyKind::CustomScalar,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.0,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.5,
    );
    assert!(tl.has_any_for(root));
    assert!(tl.node_motion_state(root).is_some());
    assert_eq!(tl.advance(0.1), 0);
    assert_eq!(tl.advance(0.6), 1);
    assert!(tl.is_finished(h_delay));
    tl.cancel(h_delay);
    tl.cancel(h_delay);

    let _ = tl.start_scalar(
        None,
        PropertyKind::Opacity,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: f64::NAN,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        f64::NAN,
    );

    let _ =
        tl.start_scalar_phase_locked(None, PropertyKind::Opacity, 0.0, 1.0, 0.0, Easing::Linear);
    let _ = tl.start_scalar_phase_locked(
        Some(root),
        PropertyKind::Opacity,
        0.0,
        1.0,
        1.0,
        Easing::Linear,
    );
    tl.set_reduce_motion(true);
    tl.set_reduce_motion(false);
    assert!(!tl.reduce_motion());

    assert_eq!(GpuMotionSlot::default(), GpuMotionSlot::IDENTITY);
    let ov = GpuMotionSlot::from_snapshot_scaled(
        NodeMotionSnapshot {
            translate: Vec2::new(1e38, 0.0),
            ..NodeMotionSnapshot::IDENTITY
        },
        Vec2::ZERO,
        100.0,
    );
    assert_eq!(ov.affine(), Affine2D::IDENTITY);
    let bad_dpr =
        GpuMotionSlot::from_snapshot_scaled(NodeMotionSnapshot::IDENTITY, Vec2::ZERO, 0.0);
    assert_eq!(bad_dpr.affine(), Affine2D::IDENTITY);

    let mut table = MotionTable::new();
    let gen0 = table.generation();
    let (o1, _, _) = table.bind_node_full(
        root,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::translate(5.0, 6.0),
        false,
    );
    let (o1_reuse, _, _) = table.bind_node_full(
        root,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::IDENTITY,
        false,
    );
    assert_eq!(o1, o1_reuse);
    let (_, i2) = table.bind_node_with_parent(n2, 0, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    let (o1_new, _) =
        table.bind_node_with_parent(root, i2, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    assert_ne!(o1_new, o1);
    let _ = table.bind_node_with_parent(n2, 999, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    assert!(table.generation() > gen0);
    table.remove_node(root);
    let _ = table.refresh_from_timeline(&tl);
}

#[test]
fn chart_vertical_axis_bars_mesh_and_missing_store() {
    assert!(
        ColoredMesh::area_strip(&[], 10.0, Color::WHITE, Color::BLACK)
            .vertices
            .is_empty()
    );
    assert!(
        ColoredMesh::area_strip(
            &[LogicalPoint::new(px(1.0), px(2.0))],
            10.0,
            Color::WHITE,
            Color::BLACK,
        )
        .vertices
        .is_empty()
    );
    let strip = ColoredMesh::area_strip(
        &[
            LogicalPoint::new(px(0.0), px(10.0)),
            LogicalPoint::new(px(20.0), px(5.0)),
        ],
        30.0,
        Color::WHITE,
        Color::BLACK,
    );
    assert_eq!(strip.vertices.len(), 4);
    assert_eq!(strip.indices.len(), 6);

    let mut content = ChartContent::new();
    let mut nan_bar = BarInstance::volume_bar(10.0, 4.0, 10.0, 20.0, Color::WHITE);
    nan_bar.x_center = f32::NAN;
    let mut no_body = BarInstance::volume_bar(20.0, 0.0, 10.0, 20.0, Color::WHITE);
    no_body.body_width = 0.0;
    let transp_body = BarInstance::volume_bar(30.0, 4.0, 10.0, 20.0, Color::TRANSPARENT);
    let mut nan_wick = BarInstance::candle(40.0, 4.0, 10.0, 20.0, 5.0, 25.0, Color::WHITE);
    nan_wick.wick_width = f32::NAN;
    let mut transp_wick = BarInstance::candle(50.0, 4.0, 10.0, 20.0, 5.0, 25.0, Color::WHITE);
    transp_wick.wick_color = Color::TRANSPARENT;
    let flat_wick = BarInstance::candle(60.0, 4.0, 10.0, 20.0, 15.0, 15.0, Color::WHITE);
    content.push_bars(vec![
        nan_bar,
        BarInstance::volume_bar(15.0, 4.0, 10.0, 20.0, Color::WHITE),
        no_body,
        transp_body,
        nan_wick,
        transp_wick,
        flat_wick,
    ]);

    content.push_polyline(PolylineLayer::new(
        vec![LogicalPoint::new(px(1.0), px(1.0))],
        px(1.0),
        Color::WHITE,
    ));
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(1.0), px(1.0)),
            LogicalPoint::new(px(2.0), px(2.0)),
        ],
        px(f32::NAN),
        Color::WHITE,
    ));
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(1.0), px(1.0)),
            LogicalPoint::new(px(2.0), px(2.0)),
        ],
        px(0.0),
        Color::WHITE,
    ));
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(1.0), px(1.0)),
            LogicalPoint::new(px(2.0), px(2.0)),
        ],
        px(1.0),
        Color::TRANSPARENT,
    ));
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(10.0), px(10.0)),
            LogicalPoint::new(px(10.0), px(50.0)),
        ],
        px(1.0),
        Color::WHITE,
    ));
    content.push_polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(20.0), px(10.0)),
                LogicalPoint::new(px(20.0), px(50.0)),
            ],
            px(1.0),
            Color::WHITE,
        )
        .with_dash(4.0, 4.0),
    );
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(30.0), px(10.0)),
            LogicalPoint::new(px(30.0), px(10.0)),
        ],
        px(1.0),
        Color::WHITE,
    ));
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(10.0), px(10.0)),
            LogicalPoint::new(px(50.0), px(10.0)),
        ],
        px(1.0),
        Color::WHITE,
    ));
    content.push_polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(10.0), px(20.0)),
                LogicalPoint::new(px(50.0), px(20.0)),
            ],
            px(1.0),
            Color::WHITE,
        )
        .with_dash(4.0, 4.0),
    );
    content.push_polyline(PolylineLayer::new(
        vec![
            LogicalPoint::new(px(10.0), px(10.0)),
            LogicalPoint::new(px(30.0), px(30.0)),
        ],
        px(1.0),
        Color::WHITE,
    ));
    content.push_polyline(
        PolylineLayer::new(
            vec![
                LogicalPoint::new(px(10.0), px(10.0)),
                LogicalPoint::new(px(10.0), px(10.0)),
                LogicalPoint::new(px(40.0), px(20.0)),
            ],
            px(1.0),
            Color::WHITE,
        )
        .with_dash(4.0, 4.0),
    );
    content.layers.push(ChartLayer::Discs(vec![
        DiscInstance::new(LogicalPoint::new(px(10.0), px(10.0)), 3.0, Color::WHITE),
        DiscInstance::new(LogicalPoint::new(px(20.0), px(10.0)), 3.0, Color::WHITE)
            .with_glow(4.0, 0.5),
    ]));

    let mut tess = TessellatedChart::default();
    tess.build_from_content(&content, LogicalPoint::ZERO, ScaleFactor::ONE);
    assert!(!tess.is_empty());

    let mut store = ChartStore::default();
    let mut app = App::new();
    let wid = app.create_window(
        "ch-miss",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let root = app.window(wid).unwrap().root();
    assert!(
        store
            .get_or_tessellate(root, LogicalPoint::ZERO, ScaleFactor::ONE)
            .is_none()
    );
}

fn png_crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn png_with_icc(icc: Option<Vec<u8>>) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut enc = image::codecs::png::PngEncoder::new(&mut buf);
    if let Some(profile) = icc {
        enc.set_icc_profile(profile).unwrap();
    }
    let pixels = [
        200u8, 80, 40, 128, 200, 80, 40, 128, 200, 80, 40, 128, 200, 80, 40, 128,
    ];
    enc.write_image(&pixels, 2, 2, image::ExtendedColorType::Rgba8)
        .unwrap();
    buf
}

#[test]
fn resources_decode_exif_icc_errors_and_svg_lru_eviction() {
    assert!(decode_image_bytes(b"not an image").is_err());

    let valid_png = png_with_icc(None);
    assert!(decode_image_bytes(&valid_png[..valid_png.len() - 12]).is_err());

    let mut base_rect = Vec::new();
    let rect_img = image::RgbaImage::from_pixel(2, 3, image::Rgba([100, 150, 200, 255]));
    rect_img
        .write_to(
            &mut std::io::Cursor::new(&mut base_rect),
            image::ImageFormat::Png,
        )
        .unwrap();
    let mut exif_data = Vec::new();
    exif_data.extend_from_slice(b"II");
    exif_data.extend_from_slice(&42u16.to_le_bytes());
    exif_data.extend_from_slice(&8u32.to_le_bytes());
    exif_data.extend_from_slice(&1u16.to_le_bytes());
    exif_data.extend_from_slice(&0x0112u16.to_le_bytes());
    exif_data.extend_from_slice(&3u16.to_le_bytes());
    exif_data.extend_from_slice(&1u32.to_le_bytes());
    exif_data.extend_from_slice(&6u16.to_le_bytes());
    exif_data.extend_from_slice(&[0u8, 0u8]);
    exif_data.extend_from_slice(&0u32.to_le_bytes());
    let mut exif_chunk = Vec::new();
    exif_chunk.extend_from_slice(&(exif_data.len() as u32).to_be_bytes());
    exif_chunk.extend_from_slice(b"eXIf");
    exif_chunk.extend_from_slice(&exif_data);
    let crc = png_crc32(&exif_chunk[4..]);
    exif_chunk.extend_from_slice(&crc.to_be_bytes());
    let mut oriented_png = Vec::with_capacity(base_rect.len() + exif_chunk.len());
    oriented_png.extend_from_slice(&base_rect[..33]);
    oriented_png.extend_from_slice(&exif_chunk);
    oriented_png.extend_from_slice(&base_rect[33..]);
    let oriented_dec = decode_image_bytes(&oriented_png).unwrap();
    assert_eq!((oriented_dec.width, oriented_dec.height), (3, 2));

    let p3_icc = ColorProfile::new_display_p3().encode().unwrap();
    let p3_dec = decode_image_bytes(&png_with_icc(Some(p3_icc))).unwrap();
    assert_eq!(p3_dec.pixels[3], 128);

    let gray_icc = ColorProfile::new_gray_with_gamma(2.2).encode().unwrap();
    assert!(decode_image_bytes(&png_with_icc(Some(gray_icc))).is_ok());
    assert!(decode_image_bytes(&png_with_icc(Some(vec![1, 2, 3, 4]))).is_ok());

    assert!(ParsedSvg::parse(b"not svg").is_err());

    let mut rm = ResourceManager::new(64);
    assert!(rm.load_svg_sync(Bytes::from_static(b"not svg")).is_err());

    let oversized = DecodedImage::from_linear_premul_srgba8(8, 8, Bytes::from(vec![255u8; 256]));
    let big_id = rm.register_decoded_image(oversized);
    assert!(rm.image(big_id).is_some());

    let mut rm2 = ResourceManager::new(64);
    let img_a = DecodedImage::from_linear_premul_srgba8(4, 4, Bytes::from(vec![10u8; 64]));
    let img_b = DecodedImage::from_linear_premul_srgba8(4, 4, Bytes::from(vec![20u8; 64]));
    let id_a = rm2.register_decoded_image(img_a.clone());
    let _ = rm2.register_decoded_image(img_b);
    assert!(rm2.image(id_a).is_none());
    let id_a2 = rm2.register_decoded_image(img_a.clone());
    assert_eq!(id_a, id_a2);
    let id_a3 = rm2.register_decoded_image(img_a);
    assert_eq!(id_a, id_a3);
    assert!(rm2.image(ResourceId(999)).is_none());

    let svg_raw = Bytes::from_static(
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\" fill=\"white\"/></svg>",
    );
    let mut rm3 = ResourceManager::new(128);
    let svg_id = rm3.load_svg_sync(svg_raw.clone()).unwrap();
    assert_eq!(rm3.load_svg_sync(svg_raw).unwrap(), svg_id);
    let img_id = rm3.register_decoded_image(DecodedImage::from_linear_premul_srgba8(
        2,
        2,
        Bytes::from(vec![255u8; 16]),
    ));
    assert!(rm3.image(svg_id).is_none());
    assert!(rm3.svg_raster(ResourceId(999), 4, 4).is_none());
    assert!(rm3.svg_raster(img_id, 4, 4).is_none());

    let r1 = rm3.svg_raster(svg_id, 2, 2).unwrap();
    let r2 = rm3.svg_raster(svg_id, 4, 4).unwrap();
    let r2_hit = rm3.svg_raster(svg_id, 4, 4).unwrap();
    assert!(Arc::ptr_eq(&r2, &r2_hit));
    assert_eq!(r1.width, 2);
    let r3 = rm3.svg_raster(svg_id, 6, 6).unwrap();
    assert_eq!(r3.width, 6);
    assert!(rm3.eviction_count() >= 1);
}

#[test]
fn scene_batch_plan_transforms_shadows_images_and_text_editor_align() {
    let mut dl = DisplayList::new();
    dl.pop_clip();
    dl.emit_chart(ChartDrawItem {
        clip_id: 0,
        motion_id: 0,
        tess: Arc::new(TessellatedChart::default()),
    });
    assert!(dl.charts.is_empty());

    dl.reset([256, 256], Color::BLACK);
    dl.items.push(RenderBatch::TexQuads {
        start: 0,
        count: 0,
        source: TexSource::Atlas(0),
    });
    dl.emit_quad(EffectQuad::solid(
        [10.0, 10.0, 20.0, 20.0],
        [0.0; 4],
        [1.0; 4],
        0,
        1,
    ));
    for (idx, rect) in [
        [10.0, 10.0, 0.0, 10.0],
        [10.0, 10.0, 10.0, 0.0],
        [10.0, 10.0, f32::INFINITY, 10.0],
    ]
    .into_iter()
    .enumerate()
    {
        dl.emit_tex_quad(
            TexQuad {
                rect,
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0; 4],
                radii: [0.0; 4],
                meta: [0, 1, TexQuad::MODE_MASK, 0],
            },
            TexSource::Atlas(idx as u16),
        );
    }
    let mut plan = BatchPlan::default();
    plan.rebuild(&dl, None);
    assert!(plan.draw_call_count >= 1);

    let mut mt_app = App::new();
    let mt_wid = mt_app.create_window(
        "xf-rect",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let mt_root = mt_app.window(mt_wid).unwrap().root();
    let mt_child = mt_app
        .window_mut(mt_wid)
        .unwrap()
        .create_box(mt_root, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    let mut mt = MotionTable::new();
    let (id_slot, _) =
        mt.bind_node_with_parent(mt_root, 0, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    let (moved_slot, _, _) = mt.bind_node_full(
        mt_child,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0, 0.0, 20.0, 20.0],
        Affine2D::translate(5.0, 5.0),
        false,
    );
    let mut dl2 = DisplayList::new();
    dl2.reset([256, 256], Color::BLACK);
    for (idx, mid) in [0u32, id_slot, moved_slot].into_iter().enumerate() {
        dl2.emit_tex_quad(
            TexQuad {
                rect: [10.0, 10.0, 20.0, 20.0],
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0; 4],
                radii: [0.0; 4],
                meta: [0, mid, TexQuad::MODE_MASK, 0],
            },
            TexSource::Atlas(idx as u16),
        );
    }
    plan.rebuild(&dl2, Some(&mt));
    assert!(plan.draw_call_count >= 1);

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "scene-cov",
            LogicalSize::new(px(400.0), px(300.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (ed_end, ed_center, ed_start) = {
        let w = app.window_mut(win).unwrap();
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().column().fill());

        let blur1 = w
            .create_box(
                root,
                LayoutStyle::default().size(px(40.0), px(40.0)),
                VisualStyle::default()
                    .with_backdrop_blur(px(4.0))
                    .with_opacity(1e-25),
            )
            .unwrap();
        let blur2 = w
            .create_box(
                blur1,
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default()
                    .with_backdrop_blur(px(4.0))
                    .with_opacity(1e-25),
            )
            .unwrap();
        let _ = w
            .create_box(
                blur2,
                LayoutStyle::default().size(px(10.0), px(10.0)),
                VisualStyle::default().with_background(Color::WHITE),
            )
            .unwrap();

        let _ = w
            .create_box(
                root,
                LayoutStyle::default().size(px(30.0), px(20.0)),
                VisualStyle::default()
                    .with_background(Color::WHITE)
                    .with_transform(TransformStyle {
                        translate: LogicalPoint::new(px(5.0), px(3.0)),
                        ..Default::default()
                    }),
            )
            .unwrap();

        let _ = w
            .create_chart(
                root,
                ChartNodeId(1),
                LayoutStyle::default().size(px(40.0), px(20.0)),
                VisualStyle::default(),
                ChartContent::new(),
            )
            .unwrap();

        for sh in [
            ShadowStyle {
                blur: px(0.0),
                spread: px(2.0),
                color: Color::BLACK,
                ..Default::default()
            },
            ShadowStyle {
                blur: px(0.0),
                spread: px(0.0),
                color: Color::BLACK,
                ..Default::default()
            },
        ] {
            let _ = w
                .create_box(
                    root,
                    LayoutStyle::default().size(px(20.0), px(10.0)),
                    VisualStyle::default().with_shadow(sh),
                )
                .unwrap();
        }

        let _ = w
            .create_node(
                root,
                NodeKind::Image(ImageNodeId(1)),
                Rc::new(LayoutStyle::default().size(px(20.0), px(20.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        let valid_dec = Arc::new(DecodedImage::from_linear_premul_srgba8(
            2,
            2,
            Bytes::from(vec![255u8; 16]),
        ));
        let _ = w
            .create_image(
                root,
                ImageNodeId(2),
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
                ImageContent::new(
                    ResourceId(1),
                    Arc::new(DecodedImage {
                        width: 0,
                        height: 2,
                        pixels: Bytes::new(),
                    }),
                ),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(3),
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
                ImageContent::new(
                    ResourceId(2),
                    Arc::new(DecodedImage {
                        width: 2,
                        height: 0,
                        pixels: Bytes::new(),
                    }),
                ),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(4),
                LayoutStyle::default().size(px(0.0), px(20.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(3), Arc::clone(&valid_dec)),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(5),
                LayoutStyle::default().size(px(20.0), px(0.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(4), Arc::clone(&valid_dec)),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(6),
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(5), Arc::clone(&valid_dec)).with_fit(ImageFit::Fill),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(7),
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(6), Arc::clone(&valid_dec))
                    .with_fit(ImageFit::Contain),
            )
            .unwrap();
        let _ = w
            .create_image(
                root,
                ImageNodeId(8),
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(7), valid_dec).with_fit(ImageFit::Cover),
            )
            .unwrap();

        let no_text_ed = w
            .create_node(
                root,
                NodeKind::Text(TextNodeId(10)),
                Rc::new(LayoutStyle::default().size(px(80.0), px(20.0))),
                VisualStyle::default_arc(),
            )
            .unwrap();
        w.insert_editor(no_text_ed, TextEditor::default());

        let ed_end = w
            .create_text(
                root,
                TextNodeId(11),
                LayoutStyle::default().size(px(80.0), px(20.0)),
                VisualStyle::default(),
                TextContent::styled("", TextStyle::default().with_align(TextAlign::End)),
            )
            .unwrap();
        w.set_focus_policy(ed_end, FocusPolicy::TabStop);
        w.insert_editor(ed_end, TextEditor::default());

        let ed_center = w
            .create_text(
                root,
                TextNodeId(12),
                LayoutStyle::default().size(px(80.0), px(20.0)),
                VisualStyle::default(),
                TextContent::styled("", TextStyle::default().with_align(TextAlign::Center)),
            )
            .unwrap();
        w.set_focus_policy(ed_center, FocusPolicy::TabStop);
        w.insert_editor(ed_center, TextEditor::default());

        let ed_start = w
            .create_text(
                root,
                TextNodeId(13),
                LayoutStyle::default().size(px(80.0), px(20.0)),
                VisualStyle::default(),
                TextContent::styled("", TextStyle::default().with_align(TextAlign::Start)),
            )
            .unwrap();
        w.set_focus_policy(ed_start, FocusPolicy::TabStop);
        let mut ph_ed = TextEditor::new();
        ph_ed.set_placeholder("Type...", Color::WHITE);
        w.insert_editor(ed_start, ph_ed);

        w.focus_node(ed_end, true);
        (ed_end, ed_center, ed_start)
    };

    app.step_window(win, 16.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        w.set_editor_text(ed_end, "abc");
        w.mark_scene_dirty();
    }
    app.step_window(win, 16.0).unwrap();

    app.key_tap(win, KeyCode::ArrowLeft, Modifiers::empty());
    app.window_mut(win).unwrap().mark_scene_dirty();
    app.step_window(win, 16.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(ed_center, true);
        w.mark_scene_dirty();
    }
    app.step_window(win, 16.0).unwrap();

    {
        let w = app.window_mut(win).unwrap();
        w.focus_node(ed_start, true);
        w.mark_scene_dirty();
    }
    let mut premul = [
        255u8, 255, 255, 128, 200, 100, 50, 128, 10, 20, 30, 0, 10, 20, 30, 255,
    ];
    crate::resources::premultiply_linear_srgba8(&mut premul);
    assert_eq!(premul[0..4], [188, 188, 188, 128]);
    let af = 128.0f32 / 255.0;
    assert_eq!(
        premul[4],
        crate::color::linear_to_srgb_u8(crate::color::srgb_u8_to_linear(200) * af)
    );
    assert_eq!(
        premul[5],
        crate::color::linear_to_srgb_u8(crate::color::srgb_u8_to_linear(100) * af)
    );
    assert_eq!(
        premul[6],
        crate::color::linear_to_srgb_u8(crate::color::srgb_u8_to_linear(50) * af)
    );
    assert_eq!(premul[8..12], [0, 0, 0, 0]);
    assert_eq!(premul[12..16], [10, 20, 30, 255]);
    let mut svg_premul = [
        128u8, 128, 128, 128, 100, 50, 25, 128, 10, 20, 30, 0, 40, 120, 200, 255,
    ];
    crate::resources::srgb_premul_to_linear_premul_srgba8(&mut svg_premul);
    assert_eq!(svg_premul[0..4], [188, 188, 188, 128]);
    assert_eq!(
        svg_premul[4],
        crate::color::linear_to_srgb_u8(crate::color::srgb_f32_to_linear(100.0 / 128.0) * af)
    );
    assert_eq!(svg_premul[8..12], [0, 0, 0, 0]);
    assert_eq!(svg_premul[12..16], [40, 120, 200, 255]);
    let color_q =
        crate::scene::TexQuad::glyph([0.0, 0.0], [0, 0, 8, 8], 256.0, [1.0; 4], 0, 0, true);
    assert_eq!(color_q.meta[2], crate::scene::TexQuad::MODE_COLOR);

    app.step_window(win, 16.0).unwrap();
}

#[test]
fn image_node_animates_tint_via_motion_slot_without_background_quad() {
    use crate::{
        event::InputKind,
        style::{NodeStateStyle, StateStyleTarget},
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "icon-tint",
            LogicalSize::new(px(120.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (btn, icon) = {
        let w = app.window_mut(win).unwrap();
        w.set_clear_color(Color::BLACK);
        let root = w.root();
        let btn = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(40.0), px(40.0))
                    .align_center()
                    .justify_center(),
                VisualStyle::default(),
            )
            .unwrap();
        let white = Arc::new(DecodedImage::from_linear_premul_srgba8(
            8,
            8,
            Bytes::from(vec![255u8; 8 * 8 * 4]),
        ));
        let rest = Color::hex(0x667788);
        let hover = Color::hex(0xEF4444);
        let icon = w
            .create_image(
                btn,
                ImageNodeId(501),
                LayoutStyle::default().size(px(20.0), px(20.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(501), white).with_tint(rest),
            )
            .unwrap();
        w.set_state_style(
            icon,
            NodeStateStyle::default()
                .with_state_source(btn)
                .with_rest(StateStyleTarget {
                    fill: Some(rest),
                    ..Default::default()
                })
                .with_hover(StateStyleTarget {
                    fill: Some(hover),
                    ..Default::default()
                })
                .with_durations(0.05, 0.05),
        );
        (btn, icon)
    };

    app.step_window(win, 16.0).unwrap();
    let slot_id = {
        let w = app.window(win).unwrap();
        assert!(w.display_list().quads.is_empty());
        assert_eq!(w.display_list().tex_quads.len(), 1);
        let tq = w.display_list().tex_quads[0];
        assert_eq!(tq.meta[2], TexQuad::MODE_IMAGE);
        assert_ne!(tq.meta[1], 0);
        let slot = w.motion().get(tq.meta[1]);
        assert!(slot.params[1] < 0.5);
        tq.meta[1]
    };

    let rest_img = app.readback(win).unwrap();
    let rest_px = rest_img.pixel_at(30, 30);
    assert!(rest_px[2] > rest_px[0]);
    assert_eq!(rest_img.pixel_at(14, 14), [0, 0, 0, 255]);

    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(30.0), px(30.0)),
            modifiers: Modifiers::empty(),
        },
    );
    app.step_window(win, 120.0).unwrap();
    {
        let w = app.window(win).unwrap();
        assert!(w.is_hovered(btn));
        assert!(w.display_list().quads.is_empty());
        assert!(w.motion().get(slot_id).params[1] > 0.5);
    }
    let hover_img = app.readback(win).unwrap();
    let hover_px = hover_img.pixel_at(30, 30);
    assert!(hover_px[0] > 200 && hover_px[1] < 100 && hover_px[2] < 100);
    assert_eq!(hover_img.pixel_at(14, 14), [0, 0, 0, 255]);
    let _ = icon;
}

proptest! {
    #[test]
    fn prop_critical_spring_zero_overshoot_and_velocity_continuity(
        stiffness in 80.0f64..900.0,
        from in -1000.0f64..1000.0,
        to in -1000.0f64..1000.0,
        retarget in -1000.0f64..1000.0,
        mid_frac in 0.1f64..0.6,
    ) {
        let cfg = SpringConfig::critical(stiffness, 1.0);
        let sp = AnalyticSpring::new(cfg, from, to, 0.0);
        let dur = sp.settle_duration();
        let lo = from.min(to) - 1e-4;
        let hi = from.max(to) + 1e-4;
        let mut prev_dist = (from - to).abs();
        for step in 1..=20 {
            let t = dur * (step as f64 / 20.0);
            let (val, _) = sp.sample(t);
            prop_assert!(val >= lo && val <= hi, "val={val} outside [{lo}, {hi}]");
            let dist = (val - to).abs();
            prop_assert!(dist <= prev_dist + 1e-3, "non-monotonic dist={dist} prev={prev_dist}");
            prev_dist = dist;
        }
        let (end_val, end_vel) = sp.sample(dur + 0.05);
        prop_assert!((end_val - to).abs() <= 1e-3);
        prop_assert!(end_vel.abs() <= 1e-3);

        let mid_t = dur * mid_frac;
        let (mid_val, mid_vel) = sp.sample(mid_t);
        let sp2 = AnalyticSpring::new(cfg, mid_val, retarget, mid_vel);
        let (s0, v0) = sp2.sample(0.0);
        prop_assert!((s0 - mid_val).abs() <= 1e-4);
        prop_assert!((v0 - mid_vel).abs() <= 1e-4);
        let (s_end, _) = sp2.sample(sp2.settle_duration() + 0.05);
        prop_assert!((s_end - retarget).abs() <= 1e-3);
    }
}

#[test]
fn motion_only_set_scalar_and_rect_override_gpu_readback() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "motion-rect-override",
            LogicalSize::new(px(240.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let (preview_node, mover_node) = {
        let w = app.window_mut(win).unwrap();
        w.set_clear_color(Color::hex(0x000000));
        let root = w.root();
        let preview = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(1.0), px(1.0)),
                VisualStyle::default()
                    .with_background(Color::srgb(0.2, 0.8, 0.4, 0.25))
                    .with_border(px(2.0), Color::hex(0x46C98E))
                    .with_radius(px(4.0)),
            )
            .unwrap();
        w.set_motion_scalar(preview, PropertyKind::RectX, 10.0);
        w.set_motion_scalar(preview, PropertyKind::RectY, 10.0);
        w.set_motion_scalar(preview, PropertyKind::RectW, 80.0);
        w.set_motion_scalar(preview, PropertyKind::RectH, 120.0);
        w.set_motion_scalar(preview, PropertyKind::Opacity, 1.0);

        let mover = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(120.0), px(20.0))
                    .size(px(40.0), px(40.0)),
                VisualStyle::default().with_background(Color::hex(0xEF6E78)),
            )
            .unwrap();
        w.set_motion_scalar(mover, PropertyKind::TranslateX, 0.0);
        w.set_motion_scalar(mover, PropertyKind::TranslateY, 0.0);
        (preview, mover)
    };

    app.step_window(win, 16.0).unwrap();
    let img0 = app.readback(win).unwrap();
    let border_left_0 = img0.pixel_at(11, 60);
    assert!(border_left_0[1] > 140);
    assert_eq!(img0.pixel_at(200, 140), [0, 0, 0, 255]);
    assert!(img0.pixel_at(140, 40)[0] > 200);

    {
        let w = app.window_mut(win).unwrap();
        let curve = TransitionCurve::Spring(SpringConfig::critical(450.0, 1.0));
        w.animate_scalar(
            Some(preview_node),
            PropertyKind::RectX,
            10.0,
            100.0,
            curve,
            0.0,
        );
        w.animate_scalar(
            Some(preview_node),
            PropertyKind::RectY,
            10.0,
            80.0,
            curve,
            0.0,
        );
        w.animate_scalar(
            Some(preview_node),
            PropertyKind::RectW,
            80.0,
            120.0,
            curve,
            0.0,
        );
        w.animate_scalar(
            Some(preview_node),
            PropertyKind::RectH,
            120.0,
            60.0,
            curve,
            0.0,
        );
        assert!(w.set_motion_scalar(mover_node, PropertyKind::TranslateX, 40.0));
        assert!(w.set_motion_scalar(mover_node, PropertyKind::TranslateY, 20.0));
    }

    let mid = app.step_window(win, 32.0).unwrap();
    assert!(mid.did_render);
    assert!(mid.motion_only_update);
    assert!(!mid.did_layout);
    assert!(!mid.did_paint);

    let mid_snap = app.window(win).unwrap().node_motion(preview_node);
    let mid_rect = mid_snap.rect_override().expect("rect override active");
    assert!(mid_rect[0] > 10.0 && mid_rect[0] < 100.0);
    assert!(mid_rect[2] > 80.0 && mid_rect[2] < 120.0);

    for _ in 0..25 {
        let out = app.step_window(win, 16.0).unwrap();
        if !out.idle {
            assert!(out.motion_only_update);
            assert!(!out.did_layout);
            assert!(!out.did_paint);
        }
    }

    let img_end = app.readback(win).unwrap();
    assert_eq!(img_end.pixel_at(20, 60), [0, 0, 0, 255]);
    assert!(img_end.pixel_at(101, 110)[1] > 140);
    assert!(img_end.pixel_at(218, 110)[1] > 140);
    assert!(img_end.pixel_at(180, 60)[0] > 200);
    assert_eq!(img_end.pixel_at(130, 30), [0, 0, 0, 255]);
}

#[test]
fn animated_push_layer_single_opacity_gpu_readback() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "push-layer-single-opacity",
            LogicalSize::new(px(120.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let host = {
        let w = app.window_mut(win).unwrap();
        w.set_clear_color(Color::hex(0x000000));
        let root = w.root();
        let host = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(80.0), px(80.0)),
                VisualStyle::default(),
            )
            .unwrap();
        let back = w
            .create_box(
                host,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(80.0), px(80.0)),
                VisualStyle::default().with_background(Color::hex(0xFFFFFF)),
            )
            .unwrap();
        let _front = w
            .create_box(
                back,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(10.0))
                    .size(px(60.0), px(60.0)),
                VisualStyle::default().with_background(Color::hex(0xFFFFFF)),
            )
            .unwrap();
        w.set_motion_scalar(host, PropertyKind::Opacity, 0.5);
        host
    };

    app.step_window(win, 16.0).unwrap();
    let img = app.readback(win).unwrap();
    let overlap_px = img.pixel_at(50, 50);
    let expected_srgb = ((0.5f32).powf(1.0 / 2.2) * 255.0).round() as i32;
    assert!(
        (i32::from(overlap_px[0]) - expected_srgb).abs() <= 14,
        "expected uniform 0.5 linear layer opacity (~{expected_srgb}), got {:?}",
        overlap_px
    );

    {
        let w = app.window_mut(win).unwrap();
        assert!(w.set_motion_scalar(host, PropertyKind::Opacity, 0.8));
    }
    let fast = app.step_window(win, 16.0).unwrap();
    assert!(fast.did_render);
    assert!(fast.motion_only_update);
    assert!(!fast.did_layout);
    assert!(!fast.did_paint);
    let img2 = app.readback(win).unwrap();
    assert!(img2.pixel_at(50, 50)[0] > overlap_px[0] + 25);
}

#[test]
fn push_layer_zero_opacity_skip_and_scale_fade_motion_only_gpu_readback() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "push-layer-zero-skip-scale",
            LogicalSize::new(px(160.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .unwrap();

    let host = {
        let w = app.window_mut(win).unwrap();
        w.set_clear_color(Color::hex(0x102030));
        let root = w.root();
        let host = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(20.0))
                    .size(px(120.0), px(120.0)),
                VisualStyle::default().with_background(Color::hex(0xE03030)),
            )
            .unwrap();
        let _child = w
            .create_box(
                host,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(20.0))
                    .size(px(80.0), px(80.0)),
                VisualStyle::default().with_background(Color::hex(0x30E050)),
            )
            .unwrap();
        let curve = crate::animation::TransitionCurve::Timed {
            duration_s: 0.12,
            easing: crate::animation::Easing::Linear,
            repeat: crate::animation::RepeatMode::Once,
        };
        w.animate_scalar(Some(host), PropertyKind::Opacity, 0.0, 1.0, curve, 0.0);
        w.animate_scalar(Some(host), PropertyKind::ScaleX, 0.5, 1.0, curve, 0.0);
        w.animate_scalar(Some(host), PropertyKind::ScaleY, 0.5, 1.0, curve, 0.0);
        host
    };

    app.step_window(win, 0.0).unwrap();
    let img_zero = app.readback(win).unwrap();
    let bg_px = img_zero.pixel_at(5, 5);
    assert_eq!(img_zero.pixel_at(80, 80), bg_px);

    let mid = app.step_window(win, 60.0).unwrap();
    assert!(mid.did_render);
    assert!(mid.motion_only_update);
    assert!(!mid.did_layout);
    assert!(!mid.did_paint);
    let img_mid = app.readback(win).unwrap();
    assert!(img_mid.pixel_at(80, 80)[1] > bg_px[1] + 40);
    assert_eq!(img_mid.pixel_at(24, 24), bg_px);

    let done = app.step_window(win, 70.0).unwrap();
    assert!(done.motion_only_update);
    let img_done = app.readback(win).unwrap();
    assert!(img_done.pixel_at(24, 24)[0] > 180);
    assert!(img_done.pixel_at(80, 80)[1] > 180);
    assert!(!app.window(win).unwrap().has_active_animations_for(host));
}

#[test]
fn translated_text_fractional_dpi_matches_static_bitmap_across_full_sweep() {
    use crate::{
        kit::context::UiContext,
        math::LogicalEdges,
        text::shaper::TextWrap,
        theme::{TextRole, Theme},
    };

    for dpr in [1.25f32, 1.5f32] {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "translated-text-parity",
                LogicalSize::new(px(220.0), px(220.0)),
                ScaleFactor::new(dpr),
            )
            .unwrap();
        let theme = Theme::dark();
        let mut ts = theme.text_style(TextRole::Numeric, Color::WHITE);
        ts.tabular_nums = true;
        ts.wrap = TextWrap::NoWrap;

        let pill = {
            let w = app.window_mut(win).unwrap();
            let root = w.root();
            let mut ctx = UiContext::new(w, theme.clone());
            ctx.window.set_clear_color(Color::BLACK);
            let pill = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .absolute()
                    .inset_xy(px(20.0), px(20.0))
                    .width(px(86.0))
                    .height(px(20.0))
                    .padding(LogicalEdges::xy(px(4.0), px(0.0)))
                    .align_center(),
                VisualStyle::default(),
            );
            ctx.mount_text_styled(
                pill,
                "43,647.9",
                ts.clone(),
                LayoutStyle::default().width_percent(1.0),
            );
            w.set_motion_scalar(pill, PropertyKind::TranslateX, 0.0);
            w.set_motion_scalar(pill, PropertyKind::TranslateY, 0.0);
            pill
        };

        app.step_window(win, 16.0).unwrap();
        let ref_img = app.readback(win).unwrap();

        let (mut min_x, mut max_x, mut min_y, mut max_y) = (u32::MAX, 0u32, u32::MAX, 0u32);
        for y in 0..ref_img.height {
            for x in 0..ref_img.width {
                if ref_img.pixel_at(x, y)[0] > 0 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        assert!(
            max_x > min_x + 30 && max_y > min_y + 8,
            "expected rendered glyphs in reference frame"
        );
        let box_x = min_x.saturating_sub(1);
        let box_y = min_y.saturating_sub(1);
        let box_w = (max_x - min_x) + 3;
        let box_h = (max_y - min_y) + 3;

        let mut prev_dy: Option<i32> = None;
        for py in 80..110u32 {
            let hy = py as f32 / dpr - 10.0;
            app.window_mut(win)
                .unwrap()
                .set_motion_scalar(pill, PropertyKind::TranslateY, hy);
            let out = app.step_window(win, 16.0).unwrap();
            assert!(out.did_render);
            assert!(out.motion_only_update);
            let img = app.readback(win).unwrap();
            let dy = (hy * dpr + 0.5).floor() as i32;
            if let Some(pdy) = prev_dy {
                assert_eq!(
                    dy - pdy,
                    1,
                    "dpr={dpr} py={py} expected monotonic 1px vertical step"
                );
            }
            prev_dy = Some(dy);
            for ry in 0..box_h {
                for rx in 0..box_w {
                    let expected = ref_img.pixel_at(box_x + rx, box_y + ry);
                    let actual = img.pixel_at(box_x + rx, ((box_y + ry) as i32 + dy) as u32);
                    for ch in 0..4 {
                        assert!(
                            expected[ch].abs_diff(actual[ch]) <= 1,
                            "dpr={dpr} py={py} hy={hy} cell=({rx},{ry}) expected={expected:?} actual={actual:?}"
                        );
                    }
                }
            }
        }

        app.window_mut(win)
            .unwrap()
            .set_motion_scalar(pill, PropertyKind::TranslateY, 0.0);
        for px_step in 10..26u32 {
            let hx = (px_step as f32 + 0.5) / dpr;
            app.window_mut(win)
                .unwrap()
                .set_motion_scalar(pill, PropertyKind::TranslateX, hx);
            let out = app.step_window(win, 16.0).unwrap();
            assert!(out.motion_only_update);
            let img = app.readback(win).unwrap();
            let dx = (hx * dpr + 0.5).floor() as i32;
            for ry in 0..box_h {
                for rx in 0..box_w {
                    let expected = ref_img.pixel_at(box_x + rx, box_y + ry);
                    let actual = img.pixel_at(((box_x + rx) as i32 + dx) as u32, box_y + ry);
                    for ch in 0..4 {
                        assert!(
                            expected[ch].abs_diff(actual[ch]) <= 1,
                            "dpr={dpr} px_step={px_step} hx={hx} cell=({rx},{ry}) expected={expected:?} actual={actual:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn animation_chart_and_scene_batch_remaining_branches_in_lib() {
    use crate::{
        animation::{
            AnimationTimeline, Easing, MotionTable, NodeMotionSnapshot, PropertyKind, RepeatMode,
            SpringConfig, TransitionCurve,
        },
        app::App,
        chart::{
            ActiveBarGlow, ActiveBarGlowShape, BarInstance, BarStyle, ChartContent,
            TessellatedChart,
        },
        color::Color,
        headless::{HeadlessApp, HeadlessBackend},
        math::{Affine2D, LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
        scene::{BatchPlan, DisplayList, TexQuad, TexSource},
        style::{LayoutStyle, VisualStyle},
        tree::ChartNodeId,
    };

    let bad_spring = SpringConfig::critical(0.0, -1.0);
    assert!(bad_spring.stiffness > 0.0 && bad_spring.mass > 0.0);

    let mut app_tmp = App::new();
    let wid = app_tmp.create_window(
        "anim-cov",
        LogicalSize::new(px(120.0), px(80.0)),
        ScaleFactor::ONE,
    );
    let root = app_tmp.window(wid).unwrap().root();

    let mut tl = AnimationTimeline::new();
    tl.start_scalar(
        Some(root),
        PropertyKind::TranslateX,
        0.0,
        10.0,
        TransitionCurve::Timed {
            duration_s: 1.0,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    assert!(tl.set_scalar(root, PropertyKind::TranslateX, 5.0));
    assert!(!tl.set_scalar(root, PropertyKind::TranslateX, 5.0));
    assert!(tl.set_scalar(root, PropertyKind::TranslateX, 7.0));

    let mut mt = MotionTable::new();
    let (o1, _, l1) = mt.bind_node_full(
        root,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0; 4],
        Affine2D::IDENTITY,
        false,
    );
    let (o2, _, l2) = mt.bind_node_full(
        root,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0; 4],
        Affine2D::IDENTITY,
        false,
    );
    assert_eq!((o1, l1), (o2, l2));
    let child = app_tmp
        .window_mut(wid)
        .unwrap()
        .create_box(root, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    let (lo1, _, ll1) = mt.bind_node_full(
        child,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0; 4],
        Affine2D::IDENTITY,
        true,
    );
    let (lo2, _, ll2) = mt.bind_node_full(
        child,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        false,
        [0.0; 4],
        Affine2D::IDENTITY,
        true,
    );
    assert_eq!((lo1, ll1), (lo2, ll2));

    let mut cc = ChartContent::new();
    cc.push_bars(vec![
        BarInstance {
            style: BarStyle::Solid,
            x_center: f32::NAN,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 1.0,
            wick_top: 10.0,
            wick_bottom: 20.0,
            stroke_width: 1.0,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            style: BarStyle::Solid,
            x_center: 10.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 1.0,
            wick_top: 10.0,
            wick_bottom: 20.0,
            stroke_width: 1.0,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            style: BarStyle::Hollow,
            x_center: 24.0,
            body_width: 8.0,
            open_y: 12.0,
            close_y: 12.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 24.0,
            stroke_width: 1.0,
            body_color: Color::WHITE,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            style: BarStyle::Hollow,
            x_center: 36.0,
            body_width: 8.0,
            open_y: 12.0,
            close_y: 24.0,
            wick_width: 1.0,
            wick_top: 12.0,
            wick_bottom: 24.0,
            stroke_width: 1.0,
            body_color: Color::TRANSPARENT,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            style: BarStyle::Ohlc,
            x_center: 48.0,
            body_width: 1.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 1.0,
            wick_top: 5.0,
            wick_bottom: 25.0,
            stroke_width: 2.0,
            body_color: Color::TRANSPARENT,
            wick_color: Color::WHITE,
            glow: None,
        },
        BarInstance {
            style: BarStyle::Ohlc,
            x_center: 60.0,
            body_width: 8.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 1.0,
            wick_top: 5.0,
            wick_bottom: 25.0,
            stroke_width: 1.0,
            body_color: Color::TRANSPARENT,
            wick_color: Color::TRANSPARENT,
            glow: None,
        },
    ]);
    cc.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SolidCandle {
            x_center: 10.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 22.0,
        },
        color: Color::TRANSPARENT,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    cc.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SolidCandle {
            x_center: 10.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 22.0,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.0,
        outer_alpha: 0.0,
    });
    cc.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SolidCandle {
            x_center: 10.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 22.0,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    cc.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::HollowCandle {
            x_center: 20.0,
            body_width: 6.0,
            open_y: 10.0,
            close_y: 20.0,
            wick_width: 0.0,
            wick_top: 8.0,
            wick_bottom: 22.0,
            stroke_width: 1.0,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    cc.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SegmentTip {
            tip: LogicalPoint::new(px(f32::MAX), px(0.0)),
            tip_radius: 2.0,
            stroke_width: 1.0,
            seg1_start: None,
            seg2_start: None,
        },
        color: Color::WHITE,
        inner_sigma: 2.0,
        outer_sigma: 6.0,
        inner_alpha: 0.5,
        outer_alpha: 0.3,
    });
    let mut tess = TessellatedChart::default();
    tess.build_from_content(&cc, LogicalPoint::ZERO, ScaleFactor::new(2.0));
    assert!(!tess.is_empty());

    let mut dl = DisplayList::default();
    dl.reset([64, 64], Color::BLACK);
    dl.emit_tex_quad(
        TexQuad {
            rect: [0.0, 0.0, 0.0, 0.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Atlas(0),
    );
    let mut bp = BatchPlan::default();
    bp.rebuild(&dl, None);

    let (anim_slot, _, _) = mt.bind_node_full(
        root,
        0,
        Vec2::ZERO,
        1.0,
        NodeMotionSnapshot::IDENTITY,
        true,
        [0.0; 4],
        Affine2D::IDENTITY,
        false,
    );
    let mut dl_flush = DisplayList::default();
    dl_flush.reset([64, 64], Color::BLACK);
    dl_flush.emit_tex_quad(
        TexQuad {
            rect: [4.0, 4.0, 12.0, 12.0],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            radii: [0.0; 4],
            meta: [0, 0, TexQuad::MODE_IMAGE, 0],
        },
        TexSource::Atlas(0),
    );
    dl_flush.emit_quad(crate::scene::EffectQuad::solid(
        [20.0, 20.0, 16.0, 16.0],
        [0.0; 4],
        [1.0, 1.0, 1.0, 1.0],
        0,
        anim_slot,
    ));
    bp.rebuild(&dl_flush, Some(&mt));

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let hwin = headless
        .create_window(
            "glow-only",
            LogicalSize::new(px(80.0), px(80.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    {
        let w = headless.window_mut(hwin).unwrap();
        let r = w.root();
        let mut glow_only = ChartContent::new();
        glow_only.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SegmentTip {
                tip: LogicalPoint::new(px(10.0), px(10.0)),
                tip_radius: 2.0,
                stroke_width: 1.0,
                seg1_start: None,
                seg2_start: None,
            },
            color: Color::WHITE,
            inner_sigma: 2.0,
            outer_sigma: 6.0,
            inner_alpha: 0.5,
            outer_alpha: 0.3,
        });
        let _ = w.create_chart(
            r,
            ChartNodeId(8888),
            LayoutStyle::default().size(px(40.0), px(40.0)),
            VisualStyle::default(),
            glow_only,
        );
    }
    headless.step_window(hwin, 16.0).unwrap();
}

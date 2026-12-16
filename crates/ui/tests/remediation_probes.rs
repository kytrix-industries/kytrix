use std::sync::Arc;

use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    chart::{ChartContent, PolylineLayer},
    color::Color,
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
    resources::{DecodedImage, ImageContent, ImageFit, ResourceId},
    style::{Clip, LayoutStyle, ShadowStyle, TransformStyle, VisualStyle},
    tree::{ChartNodeId, ImageNodeId},
};

#[test]
fn eval_clip_singular_matrix_clips_out() {
    for scale in [Vec2::new(0.002, 0.002), Vec2::new(0.0, 1.0)] {
        let mut h = HeadlessApp::new(HeadlessBackend::Auto);
        let bg = Color::hex(0x101014);
        let win = h
            .create_window(
                "singular-clip",
                LogicalSize::new(px(128.0), px(128.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        {
            let w = h.window_mut(win).expect("w");
            w.set_clear_color(bg);
            let root = w.root();
            let _ = w.set_layout_style(root, LayoutStyle::default().fill());
            let parent = w
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(-4936.0), px(-4936.0))
                        .size(px(10_000.0), px(10_000.0))
                        .clip(Clip::Bounds),
                    VisualStyle::default().with_transform(TransformStyle {
                        scale,
                        ..Default::default()
                    }),
                )
                .expect("parent");
            let _ = w
                .create_box(
                    parent,
                    LayoutStyle::default().fill(),
                    VisualStyle::default().with_background(Color::hex(0xFF0000)),
                )
                .expect("child");
        }
        h.step_window(win, 16.0).expect("step");
        let img = h.readback(win).expect("readback");
        let px_mid = img.pixel_at(64, 64);
        let exp = bg.to_srgb_u8();
        for ch in 0..3 {
            assert!(
                px_mid[ch].abs_diff(exp[ch]) <= 2,
                "singular clip scale {scale:?} leaked at center: got {px_mid:?} expected {exp:?}"
            );
        }
    }
}

#[test]
fn eval_clip_depth_45_enforced_beyond_32() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let bg = Color::hex(0x101014);
    let win = h
        .create_window(
            "deep-clip",
            LogicalSize::new(px(128.0), px(128.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = h.window_mut(win).expect("w");
        w.set_clear_color(bg);
        let mut cur = w.root();
        let _ = w.set_layout_style(cur, LayoutStyle::default().fill());
        for _ in 0..44 {
            cur = w
                .create_box(
                    cur,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .size(px(120.0), px(120.0))
                        .clip(Clip::Bounds),
                    VisualStyle::default(),
                )
                .expect("outer clip");
        }
        let inner = w
            .create_box(
                cur,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(40.0), px(40.0))
                    .clip(Clip::Bounds),
                VisualStyle::default(),
            )
            .expect("clip 45");
        let _ = w
            .create_box(
                inner,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(120.0), px(120.0)),
                VisualStyle::default().with_background(Color::hex(0x00FF00)),
            )
            .expect("leaf");
    }
    h.step_window(win, 16.0).expect("step");
    let img = h.readback(win).expect("readback");
    let inside = img.pixel_at(20, 20);
    let clipped = img.pixel_at(80, 80);
    assert!(
        inside[1] > 200,
        "inside depth-45 clip must render: {inside:?}"
    );
    assert!(
        clipped[1] < 30,
        "outside depth-45 clip (inside depth 1..44) must clip out: {clipped:?}"
    );
}

#[test]
fn chart_aa_feather_tiny_and_negative_render_cleanly() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let bg = Color::hex(0x101014);
    let win = h
        .create_window(
            "chart-feather",
            LogicalSize::new(px(160.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = h.window_mut(win).expect("w");
        w.set_clear_color(bg);
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        let mut content = ChartContent::new();
        content.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(0.0), px(40.0)),
                LogicalPoint::new(px(160.0), px(120.0)),
            ],
            px(20_000_000.0),
            Color::hex(0x38BDF8),
        ));
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(20.0), px(16.0)),
                    LogicalPoint::new(px(140.0), px(16.0)),
                ],
                px(2.0),
                Color::hex(0x22C55E),
            )
            .with_glow(10.0, 0.5),
        );
        let _ = w
            .create_chart(
                root,
                ChartNodeId(1),
                LayoutStyle::default().fill(),
                VisualStyle::default(),
                content,
            )
            .expect("chart");
    }
    h.step_window(win, 16.0).expect("step");
    let img = h.readback(win).expect("readback");
    let center = img.pixel_at(80, 80);
    let exp = Color::hex(0x38BDF8).to_srgb_u8();
    for ch in 0..3 {
        assert!(
            center[ch].abs_diff(exp[ch]) <= 3,
            "tiny aa_feather produced corrupted channel {ch}: got {center:?} exp {exp:?}"
        );
    }
}

#[test]
fn backdrop_dark_srgb_dither_has_bounded_noise() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let bg = Color::hex(0x060608);
    let win = h
        .create_window(
            "dark-dither",
            LogicalSize::new(px(128.0), px(128.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = h.window_mut(win).expect("w");
        w.set_clear_color(bg);
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        let _ = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(16.0), px(16.0))
                    .size(px(96.0), px(96.0)),
                VisualStyle::default().with_backdrop_blur(px(8.0)),
            )
            .expect("bd");
    }
    h.step_window(win, 16.0).expect("step");
    let img = h.readback(win).expect("readback");
    let exp = bg.to_srgb_u8();
    for y in 24..104u32 {
        for x in 24..104u32 {
            let p = img.pixel_at(x, y);
            for ch in 0..3 {
                assert!(
                    p[ch].abs_diff(exp[ch]) <= 1,
                    "excessive dark dither at ({x},{y}) ch {ch}: got {p:?} exp {exp:?}"
                );
            }
        }
    }
}

#[test]
fn translucent_push_layer_backdrop_blur_samples_root_not_cleared_black() {
    let mut h1 = HeadlessApp::new(HeadlessBackend::Auto);
    let w1 = h1
        .create_window(
            "layer-bd-split",
            LogicalSize::new(px(128.0), px(128.0)),
            ScaleFactor::ONE,
        )
        .expect("w1");
    {
        let w = h1.window_mut(w1).expect("w");
        w.set_clear_color(Color::hex(0x101014));
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        let _ = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(0.0))
                    .size(px(64.0), px(128.0)),
                VisualStyle::default().with_background(Color::hex(0xFF0000)),
            )
            .expect("left red");
        let _ = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(64.0), px(0.0))
                    .size(px(64.0), px(128.0)),
                VisualStyle::default().with_background(Color::hex(0x0000FF)),
            )
            .expect("right blue");
        let layer = w
            .create_box(
                root,
                LayoutStyle::default().fill(),
                VisualStyle::default().with_opacity(0.5),
            )
            .expect("layer");
        let _ = w
            .create_box(
                layer,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(40.0), px(32.0))
                    .size(px(48.0), px(64.0)),
                VisualStyle::default().with_backdrop_blur(px(8.0)),
            )
            .expect("bd");
        let _ = w
            .create_box(
                layer,
                LayoutStyle::default().size(px(1.0), px(1.0)),
                VisualStyle::default(),
            )
            .expect("dummy");
    }
    h1.step_window(w1, 16.0).expect("step");
    let img1 = h1.readback(w1).expect("readback");
    let px_near_seam = img1.pixel_at(58, 64);
    assert!(
        px_near_seam[2] > 10,
        "backdrop blur inside translucent layer must blur underlying blue half across seam: {px_near_seam:?}"
    );

    let mut h2 = HeadlessApp::new(HeadlessBackend::Auto);
    let bg = Color::hex(0x22CC44);
    let w2 = h2
        .create_window(
            "layer-bd-clear",
            LogicalSize::new(px(128.0), px(128.0)),
            ScaleFactor::ONE,
        )
        .expect("w2");
    {
        let w = h2.window_mut(w2).expect("w");
        w.set_clear_color(bg);
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        let layer = w
            .create_box(
                root,
                LayoutStyle::default().fill(),
                VisualStyle::default().with_opacity(0.5),
            )
            .expect("layer");
        let _ = w
            .create_box(
                layer,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(32.0), px(32.0))
                    .size(px(64.0), px(64.0)),
                VisualStyle::default().with_backdrop_blur(px(6.0)),
            )
            .expect("bd");
        let _ = w
            .create_box(
                layer,
                LayoutStyle::default().size(px(1.0), px(1.0)),
                VisualStyle::default(),
            )
            .expect("dummy");
    }
    h2.step_window(w2, 16.0).expect("step");
    let img2 = h2.readback(w2).expect("readback");
    let mid = img2.pixel_at(64, 64);
    let exp = bg.to_srgb_u8();
    for ch in 0..3 {
        assert!(
            mid[ch].abs_diff(exp[ch]) <= 3,
            "backdrop blur inside PushLayer before any root draw must sample cleared root_res: got {mid:?} exp {exp:?}"
        );
    }
}

#[test]
fn transitive_backdrop_partial_damage_matches_full_frame() {
    let build = |h: &mut HeadlessApp, q_color: Color| {
        let win = h
            .create_window(
                "transitive-bd",
                LogicalSize::new(px(240.0), px(160.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        let q = {
            let w = h.window_mut(win).expect("w");
            w.set_clear_color(Color::hex(0x141820));
            let root = w.root();
            let _ = w.set_layout_style(root, LayoutStyle::default().fill());
            let q = w
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(10.0), px(20.0))
                        .size(px(60.0), px(60.0)),
                    VisualStyle::default().with_background(q_color),
                )
                .expect("q");
            let _ = w
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(10.0), px(20.0))
                        .size(px(40.0), px(40.0)),
                    VisualStyle::default().with_backdrop_blur(px(8.0)),
                )
                .expect("bd_a");
            let _ = w
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(60.0), px(20.0))
                        .size(px(40.0), px(40.0)),
                    VisualStyle::default().with_backdrop_blur(px(8.0)),
                )
                .expect("bd_b");
            let _ = w
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(180.0), px(100.0))
                        .size(px(40.0), px(40.0)),
                    VisualStyle::default().with_backdrop_blur(px(8.0)),
                )
                .expect("bd_c");
            q
        };
        (win, q)
    };

    let mut hp = HeadlessApp::new(HeadlessBackend::Auto);
    let (wp, qp) = build(&mut hp, Color::hex(0x2563EB));
    hp.step_window(wp, 16.0).expect("p1");
    let _ = hp.window_mut(wp).expect("w").set_visual_style(
        qp,
        VisualStyle::default().with_background(Color::hex(0xF43F5E)),
    );
    hp.step_window(wp, 16.0).expect("p2");
    assert!(hp.gpu_telemetry(wp).expect("tel").partial_scissor_frames >= 1);

    let mut hf = HeadlessApp::new(HeadlessBackend::Auto);
    let (wf, _) = build(&mut hf, Color::hex(0xF43F5E));
    hf.step_window(wf, 16.0).expect("f1");

    let diff = hp
        .readback(wp)
        .expect("rp")
        .diff(&hf.readback(wf).expect("rf"), 1)
        .expect("diff");
    assert_eq!(diff.differing_pixels, 0, "diff: {diff:?}");
}

#[test]
fn motion_table_clip_none_overflowing_child_and_shadow_no_ghosting() {
    let build = |h: &mut HeadlessApp, tx: f32| {
        let win = h
            .create_window(
                "motion-overflow",
                LogicalSize::new(px(240.0), px(180.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        let parent = {
            let w = h.window_mut(win).expect("w");
            w.set_clear_color(Color::hex(0x14161A));
            let root = w.root();
            let _ = w.set_layout_style(root, LayoutStyle::default().fill());
            let parent = w
                .create_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(20.0), px(20.0))
                        .size(px(40.0), px(40.0)),
                    VisualStyle::default()
                        .with_background(Color::hex(0x22C55E))
                        .with_shadow(ShadowStyle {
                            offset: LogicalPoint::new(px(6.0), px(8.0)),
                            blur: px(12.0),
                            spread: px(2.0),
                            color: Color::BLACK,
                        })
                        .with_transform(TransformStyle {
                            translate: LogicalPoint::new(px(tx), px(0.0)),
                            ..Default::default()
                        }),
                )
                .expect("parent");
            let _ = w
                .create_box(
                    parent,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(70.0), px(60.0))
                        .size(px(30.0), px(30.0)),
                    VisualStyle::default().with_background(Color::hex(0xF59E0B)),
                )
                .expect("overflowing child");
            parent
        };
        (win, parent)
    };

    let mut hp = HeadlessApp::new(HeadlessBackend::Auto);
    let (wp, parent) = build(&mut hp, 0.0);
    hp.step_window(wp, 16.0).expect("init");
    {
        let w = hp.window_mut(wp).expect("w");
        w.animate_scalar(
            Some(parent),
            PropertyKind::TranslateX,
            0.0,
            80.0,
            TransitionCurve::Timed {
                duration_s: 0.1,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    let o_bind = hp.step_window(wp, 16.0).expect("bind");
    assert!(o_bind.did_render);
    let rebuilds_after_bind = hp.batch_rebuilds(wp);
    let o1 = hp.step_window(wp, 40.0).expect("mid");
    assert!(o1.motion_only_update);
    let o2 = hp.step_window(wp, 60.0).expect("end");
    assert!(o2.motion_only_update);
    assert_eq!(hp.batch_rebuilds(wp), rebuilds_after_bind);

    let mut hf = HeadlessApp::new(HeadlessBackend::Auto);
    let (wf, _) = build(&mut hf, 80.0);
    hf.step_window(wf, 16.0).expect("ref");

    let diff = hp
        .readback(wp)
        .expect("rp")
        .diff(&hf.readback(wf).expect("rf"), 1)
        .expect("diff");
    assert_eq!(diff.differing_pixels, 0, "ghosting diff: {diff:?}");
}

#[test]
fn image_cache_lru_over_512_preserves_current_frame_and_clamps_16384() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let win = h
        .create_window(
            "img-lru",
            LogicalSize::new(px(128.0), px(128.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let px_red = Arc::new(DecodedImage::from_srgb_rgba8(1, 1, vec![255, 0, 0, 255]));
    let px_blue = Arc::new(DecodedImage::from_srgb_rgba8(1, 1, vec![0, 0, 255, 255]));
    let px_wide = Arc::new(DecodedImage::from_srgb_rgba8(
        16_385,
        1,
        vec![255u8; 16_385 * 4],
    ));

    let (nodes, trigger_box) = {
        let w = h.window_mut(win).expect("w");
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        let mut nodes = Vec::with_capacity(516);
        for i in 0..516u32 {
            let x = (i % 32) as f32 * 4.0;
            let y = (i / 32) as f32 * 4.0;
            let n = w
                .create_image(
                    root,
                    ImageNodeId(i + 1),
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(x), px(y))
                        .size(px(4.0), px(4.0)),
                    VisualStyle::default(),
                    ImageContent::new(ResourceId(1000 + i), Arc::clone(&px_red))
                        .with_fit(ImageFit::Fill),
                )
                .expect("img");
            nodes.push(n);
        }
        let _ = w
            .create_image(
                root,
                ImageNodeId(9999),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(80.0), px(80.0))
                    .size(px(16.0), px(4.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(9999), Arc::clone(&px_wide)).with_fit(ImageFit::Fill),
            )
            .expect("wide img");
        let trigger = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(100.0), px(100.0))
                    .size(px(8.0), px(8.0)),
                VisualStyle::default().with_background(Color::hex(0x112233)),
            )
            .expect("trigger");
        (nodes, trigger)
    };
    h.step_window(win, 16.0).expect("f1");

    {
        let w = h.window_mut(win).expect("w");
        for (idx, &n) in nodes.iter().enumerate().take(7).skip(1) {
            w.set_image(
                n,
                ImageContent::new(ResourceId(2000 + idx as u32), Arc::clone(&px_blue))
                    .with_fit(ImageFit::Fill),
            );
        }
    }
    h.step_window(win, 16.0).expect("f2");
    let img_f2 = h.readback(win).expect("r2");
    assert!(img_f2.pixel_at(2, 2)[0] > 200, "kept image 0 must stay red");
    assert!(img_f2.pixel_at(6, 2)[2] > 200, "new image 1 must be blue");
    let alloc_before_f3 = h.gpu_telemetry(win).expect("tel2").gpu_alloc_count;

    let _ = h.window_mut(win).expect("w").set_visual_style(
        trigger_box,
        VisualStyle::default().with_background(Color::hex(0x445566)),
    );
    h.step_window(win, 16.0).expect("f3");
    let alloc_after_f3 = h.gpu_telemetry(win).expect("tel3").gpu_alloc_count;
    assert_eq!(alloc_after_f3, alloc_before_f3);

    {
        let w = h.window_mut(win).expect("w");
        for &n in &nodes[7..27] {
            w.remove_node(n);
        }
        for k in 0..10u32 {
            let _ = w
                .create_image(
                    w.root(),
                    ImageNodeId(3000 + k),
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(64.0 + k as f32 * 4.0), px(96.0))
                        .size(px(4.0), px(4.0)),
                    VisualStyle::default(),
                    ImageContent::new(ResourceId(3000 + k), Arc::clone(&px_blue))
                        .with_fit(ImageFit::Fill),
                )
                .expect("img f4");
        }
    }
    h.step_window(win, 16.0).expect("f4");
    let alloc_before_f5 = h.gpu_telemetry(win).expect("tel4").gpu_alloc_count;
    let _ = h.window_mut(win).expect("w").set_visual_style(
        trigger_box,
        VisualStyle::default().with_background(Color::hex(0x778899)),
    );
    h.step_window(win, 16.0).expect("f5");
    let alloc_after_f5 = h.gpu_telemetry(win).expect("tel5").gpu_alloc_count;
    assert_eq!(alloc_after_f5, alloc_before_f5);

    {
        let w = h.window_mut(win).expect("w");
        let _ = w
            .create_image(
                w.root(),
                ImageNodeId(4000),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(0.0), px(112.0))
                    .size(px(4.0), px(4.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(1007), Arc::clone(&px_red)).with_fit(ImageFit::Fill),
            )
            .expect("reupload evicted");
    }
    h.step_window(win, 16.0).expect("f6");
    let alloc_after_f6 = h.gpu_telemetry(win).expect("tel6").gpu_alloc_count;
    assert_eq!(alloc_after_f6, alloc_after_f5);
    let img_f6 = h.readback(win).expect("r6");
    assert!(img_f6.pixel_at(2, 114)[0] > 200);
}

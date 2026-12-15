use proptest::prelude::*;
use ui::{
    animation::{
        AnalyticSpring, AnimationTimeline, Easing, GpuMotionSlot, MotionTable, NodeMotionSnapshot,
        PropertyKind, RepeatMode, SpringConfig, TransitionCurve,
    },
    app::App,
    chart::{ChartContent, ColoredMesh},
    color::{Color, linear_to_srgb_u8, srgb_f32_to_linear, srgb_u8_to_linear},
    headless::{HeadlessApp, HeadlessBackend},
    math::{
        CornerRadii, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, Vec2,
        normalize_corner_radii, px, sd_rounded_rect,
    },
    style::{GradientKind, GradientStyle, LayoutStyle, ShadowStyle, TransformStyle, VisualStyle},
    theme::{blend_over, relative_luminance, wcag_contrast_ratio},
    tree::ChartNodeId,
};

fn any_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        any::<f32>(),
        Just(0.0f32),
        Just(-0.0f32),
        Just(f32::NAN),
        Just(f32::INFINITY),
        Just(f32::NEG_INFINITY),
        Just(f32::MAX),
        Just(f32::MIN),
        Just(1e-30f32),
        Just(2e38f32),
        Just(-2e9f32),
        Just(2e9f32),
    ]
}

fn any_f64() -> impl Strategy<Value = f64> {
    prop_oneof![
        any::<f64>(),
        Just(0.0f64),
        Just(-0.0f64),
        Just(f64::NAN),
        Just(f64::INFINITY),
        Just(f64::NEG_INFINITY),
        Just(1e160f64),
        Just(1e200f64),
        Just(1e308f64),
        Just(-1e308f64),
    ]
}

#[test]
fn exhaustive_srgb_u8_roundtrip_and_monotonicity_proof() {
    let mut prev_lin = -1.0f32;
    for u in 0u8..=255u8 {
        let lin = srgb_u8_to_linear(u);
        assert!(lin.is_finite() && (0.0..=1.0).contains(&lin));
        assert!(lin > prev_lin);
        prev_lin = lin;
        assert_eq!(linear_to_srgb_u8(lin), u);
    }
    let mut prev_u8 = 0u8;
    for step in 0u32..=16_384u32 {
        let v = step as f32 / 16_384.0;
        let out = linear_to_srgb_u8(v);
        assert!(out >= prev_u8);
        prev_u8 = out;
    }
    assert_eq!(linear_to_srgb_u8(0.0), 0);
    assert_eq!(linear_to_srgb_u8(1.0), 255);
    assert_eq!(linear_to_srgb_u8(-1.0), 0);
    assert_eq!(linear_to_srgb_u8(2.0), 255);
    assert_eq!(linear_to_srgb_u8(f32::NAN), 0);
    assert_eq!(linear_to_srgb_u8(f32::INFINITY), 255);
    assert_eq!(linear_to_srgb_u8(f32::NEG_INFINITY), 0);
}

#[test]
fn color_layout_const_and_constructor_equivalence() {
    assert_eq!(std::mem::size_of::<Color>(), 16);
    assert_eq!(std::mem::align_of::<Color>(), 4);

    const C_HEX: Color = Color::hex(0x46C98E);
    const C_RGB8: Color = Color::rgb8(0x46, 0xC9, 0x8E);
    const C_RGBA8: Color = Color::rgba8(0x46, 0xC9, 0x8E, 255);
    const C_SRGB: Color = Color::srgb(
        0x46 as f32 / 255.0,
        0xC9 as f32 / 255.0,
        0x8E as f32 / 255.0,
        1.0,
    );
    const C_OP: Color = Color::WHITE.with_opacity(0.016);
    const C_PREMUL: [f32; 4] = C_OP.to_premul_linear();
    assert_eq!(C_HEX, C_RGB8);
    assert_eq!(C_HEX, C_RGBA8);
    assert_eq!(C_HEX, C_SRGB);
    assert_eq!(C_PREMUL, [0.016, 0.016, 0.016, 0.016]);

    for k in 0u8..=255u8 {
        let g = 255 - k;
        let b = k / 2;
        let a = Color::rgb8(k, g, b);
        let h = Color::hex((u32::from(k) << 16) | (u32::from(g) << 8) | u32::from(b));
        let ra = Color::rgba8(k, g, b, k);
        let sf = Color::srgb(
            k as f32 / 255.0,
            g as f32 / 255.0,
            b as f32 / 255.0,
            k as f32 / 255.0,
        );
        assert_eq!(a, h);
        assert_eq!(
            a.to_premul_linear().map(f32::to_bits),
            h.to_premul_linear().map(f32::to_bits)
        );
        assert_eq!(ra, sf);
        assert_eq!(
            ra.to_premul_linear().map(f32::to_bits),
            sf.to_premul_linear().map(f32::to_bits)
        );
        assert_eq!(ra.to_srgb_u8(), [k, g, b, k]);
    }

    let neg_zero = Color::srgb(-0.0, f32::NAN, f32::NEG_INFINITY, f32::INFINITY);
    let bits = neg_zero.to_premul_linear().map(f32::to_bits);
    assert_eq!(
        bits,
        [
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            0.0f32.to_bits(),
            1.0f32.to_bits()
        ]
    );
    assert_eq!(format!("{C_HEX:?}"), "Color(#46C98E)");
    assert_eq!(format!("{C_OP:?}"), "Color(#FFFFFF04, a=0.0160)");
}

#[test]
fn srgb_f32_to_linear_accuracy_and_monotonicity_proof() {
    let mut prev = -1.0f32;
    for i in 0..=10_000u32 {
        let x = i as f32 / 10_000.0;
        let approx = srgb_f32_to_linear(x);
        assert!(approx.is_finite() && (0.0..=1.0).contains(&approx));
        assert!(approx >= prev);
        prev = approx;
        let xd = f64::from(x);
        let exact = if xd <= 0.04045 {
            xd / 12.92
        } else {
            ((xd + 0.055) / 1.055).powf(2.4)
        };
        assert!(
            (f64::from(approx) - exact).abs() < 1e-5,
            "x={x} approx={approx} exact={exact}"
        );
    }
    for k in 0u8..=255u8 {
        assert_eq!(
            srgb_f32_to_linear(k as f32 / 255.0).to_bits(),
            srgb_u8_to_linear(k).to_bits()
        );
    }
    assert_eq!(srgb_f32_to_linear(-1.0).to_bits(), 0.0f32.to_bits());
    assert_eq!(srgb_f32_to_linear(-0.0).to_bits(), 0.0f32.to_bits());
    assert_eq!(srgb_f32_to_linear(f32::NAN).to_bits(), 0.0f32.to_bits());
    assert_eq!(
        srgb_f32_to_linear(f32::NEG_INFINITY).to_bits(),
        0.0f32.to_bits()
    );
    assert_eq!(srgb_f32_to_linear(1.0), 1.0);
    assert_eq!(srgb_f32_to_linear(2.0), 1.0);
    assert_eq!(srgb_f32_to_linear(f32::INFINITY), 1.0);
}

#[test]
fn color_linear_premul_lerp_and_blend_over_identity_proof() {
    let green = Color::hex(0x46C98E);
    let accent = Color::hex(0xDDD6C7);
    assert_eq!(blend_over(Color::TRANSPARENT, green), green);
    assert_eq!(blend_over(green, Color::BLACK), green);
    assert_eq!(green.lerp(accent, 0.0), green);
    assert_eq!(green.lerp(accent, 1.0), accent);
    assert_eq!(
        Color::BLACK.lerp(Color::WHITE, 0.5).to_srgb_u8(),
        [188, 188, 188, 255]
    );

    let peak = green.with_opacity(0.28);
    let green_lin = green.to_premul_linear();
    for t in [0.1f32, 0.25, 0.5, 0.75, 0.9] {
        let out = peak.lerp(Color::TRANSPARENT, t);
        let exp_a = 0.28 * (1.0 - t);
        assert!((out.alpha() - exp_a).abs() < 1e-5);
        let p = out.to_premul_linear();
        for ch in 0..3 {
            assert!((p[ch] / p[3] - green_lin[ch]).abs() < 1e-5);
        }

        let fade_in = Color::TRANSPARENT.lerp(accent.with_opacity(0.5), t);
        let accent_lin = accent.to_premul_linear();
        let pf = fade_in.to_premul_linear();
        assert!((fade_in.alpha() - 0.5 * t).abs() < 1e-5);
        for ch in 0..3 {
            assert!((pf[ch] / pf[3] - accent_lin[ch]).abs() < 1e-5);
        }
    }
}

#[test]
fn spring_lyapunov_no_premature_settle_and_extreme_stability() {
    let sp = AnalyticSpring::new(SpringConfig::new(1e-5, 0.0, 1e5), 0.0, 0.0, 0.0009);
    assert!(sp.settle_duration() > 0.0);
    for cfg in [
        SpringConfig::new(1.0, 1e160, 1.0),
        SpringConfig::new(1e200, 1e200, 1e200),
        SpringConfig::new(0.0, 0.0, 0.0),
        SpringConfig::new(-10.0, -5.0, -1.0),
        SpringConfig::new(f64::NAN, f64::INFINITY, f64::NEG_INFINITY),
    ] {
        let s = AnalyticSpring::new(cfg, 1e308, -1e308, 1e100);
        for t in [
            -1.0,
            0.0,
            0.016,
            1.0,
            s.settle_duration(),
            f64::INFINITY,
            f64::NAN,
        ] {
            let (p, v) = s.sample(t);
            assert!(p.is_finite() && v.is_finite());
        }
        assert_eq!(s.sample(f64::INFINITY), (s.target(), 0.0));
        assert_eq!(s.sample(s.settle_duration()), (s.target(), 0.0));
    }
}

#[test]
fn motion_table_topological_order_and_oob_parent_safety() {
    let mut app = App::new();
    let wid = app.create_window(
        "mt",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let win = app.window_mut(wid).unwrap();
    let root = win.root();
    let a = win
        .create_box(root, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    let b = win
        .create_box(root, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    let mut mt = MotionTable::new();
    let (sa, _) = mt.bind_node_with_parent(a, 999, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    let (_, bi) = mt.bind_node_with_parent(b, 0, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    let (sa2, _) = mt.bind_node_with_parent(a, bi, Vec2::ZERO, 1.0, NodeMotionSnapshot::IDENTITY);
    assert!(sa2 > bi && sa2 > sa);
    let mut tl = AnimationTimeline::new();
    tl.start_scalar(
        Some(b),
        PropertyKind::TranslateX,
        0.0,
        50.0,
        TransitionCurve::Timed {
            duration_s: 0.1,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        0.0,
    );
    tl.advance(0.1);
    assert!(mt.refresh_from_timeline(&tl));
    assert!((mt.get(sa2).affine().tx - 50.0).abs() < 1e-3);
}

#[test]
fn core_engine_edge_paths_color_math_anim_chart_tree_and_scene() {
    let tiny = Color::srgb(1.0, 1.0, 1.0, f32::from_bits(1));
    let subnormal_lerp = tiny
        .lerp(Color::srgb(0.0, 0.0, 0.0, f32::from_bits(1)), 0.5)
        .to_premul_linear();
    assert!(subnormal_lerp.iter().all(|v| v.is_finite()));
    let overflow_lerp = Color::WHITE.lerp(Color::BLACK, f32::MAX).to_premul_linear();
    assert!(overflow_lerp.iter().all(|v| v.is_finite()));
    assert_eq!(Color::WHITE.lerp(Color::BLACK, f32::MAX), Color::BLACK);
    assert_eq!(Color::WHITE.lerp(Color::BLACK, f32::NAN), Color::WHITE);

    assert_eq!(normalize_corner_radii([4.0; 4], 0.0, 10.0), [0.0; 4]);
    assert_eq!(normalize_corner_radii([4.0; 4], 10.0, 0.0), [0.0; 4]);

    assert!(
        ColoredMesh::area_strip(&[], 10.0, Color::WHITE, Color::BLACK)
            .vertices
            .is_empty()
    );

    let crit = AnalyticSpring::new(SpringConfig::new(100.0, 20.0, 1.0), 0.0, 100.0, 10.0);
    assert!(crit.settle_duration() > 0.0);
    let (cp, cv) = crit.sample(0.1);
    assert!(cp.is_finite() && cv.is_finite());
    let settled = AnalyticSpring::new(SpringConfig::SNAPPY, 5.0, 5.0, 0.0);
    assert_eq!(settled.settle_duration(), 0.0);
    let nan_sp = AnalyticSpring::new(SpringConfig::SNAPPY, f64::NAN, 10.0, f64::INFINITY);
    assert!(nan_sp.sample(0.1).0.is_finite());
    let bisect = Easing::CubicBezier(0.0, 0.0, 0.0, 1.0).eval(5e-4);
    assert!(bisect.is_finite() && bisect > 0.0);

    let mut app = App::new();
    let wid = app.create_window(
        "edge",
        LogicalSize::new(px(120.0), px(120.0)),
        ScaleFactor::ONE,
    );
    let win = app.window_mut(wid).unwrap();
    let root = win.root();
    let doomed = win
        .create_box(root, LayoutStyle::default(), VisualStyle::default())
        .unwrap();
    win.remove_node(doomed);
    assert!(
        win.set_visual_style(doomed, VisualStyle::default())
            .is_err()
    );

    let mut tl = AnimationTimeline::new();
    assert_eq!(tl.advance(f64::NAN), 0);
    let _ = tl.start_scalar(
        Some(root),
        PropertyKind::CustomScalar,
        0.0,
        1.0,
        TransitionCurve::Timed {
            duration_s: 0.5,
            easing: Easing::Linear,
            repeat: RepeatMode::Once,
        },
        1.0,
    );
    assert_eq!(tl.advance(0.1), 0);
    assert!(tl.node_motion_state(root).is_some());
    tl.set_reduce_motion(true);
    tl.set_reduce_motion(false);
    assert!(!tl.reduce_motion());

    let slot0 = GpuMotionSlot::from_snapshot_scaled(NodeMotionSnapshot::IDENTITY, Vec2::ZERO, 0.0);
    assert_eq!(slot0.affine(), ui::math::Affine2D::IDENTITY);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let hwin = headless
        .create_window(
            "scene-edge",
            LogicalSize::new(px(300.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .unwrap();
    {
        let w = headless.window_mut(hwin).unwrap();
        let hroot = w.root();
        let _ = w.set_layout_style(hroot, LayoutStyle::default().column().fill());

        let blur1 = w
            .create_box(
                hroot,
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
                hroot,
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
                hroot,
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
                    hroot,
                    LayoutStyle::default().size(px(20.0), px(10.0)),
                    VisualStyle::default().with_shadow(sh),
                )
                .unwrap();
        }
        let _ = w
            .create_box(
                hroot,
                LayoutStyle::default().size(px(20.0), px(10.0)),
                VisualStyle::default().with_gradient(GradientStyle {
                    kind: GradientKind::Vertical,
                    start: Color::WHITE,
                    end: Color::BLACK,
                }),
            )
            .unwrap();
    }
    headless.step_window(hwin, 16.0).unwrap();
}

proptest! {
    #[test]
    fn prop_logical_px_clamp_never_panics(x in any_f32(), a in any_f32(), b in any_f32()) {
        let out = px(x).clamp(px(a), px(b));
        if a.is_finite() && b.is_finite() {
            let (lo, hi) = (a.min(b), a.max(b));
            prop_assert!(out.0.is_finite() && out.0 >= lo && out.0 <= hi);
        }
    }

    #[test]
    fn prop_snap_rect_finite_and_non_negative(
        x in any_f32(),
        y in any_f32(),
        w in any_f32(),
        h in any_f32(),
        dpr in any_f32(),
    ) {
        let sf = ScaleFactor::new(dpr);
        prop_assert!(sf.value().is_finite() && sf.value() >= 0.25 && sf.value() <= 16.0);
        let (phys, dev) = sf.snap_rect(LogicalRect::new(px(x), px(y), px(w), px(h)));
        prop_assert!(phys.iter().all(|v| v.is_finite()));
        prop_assert!(phys[2] >= 0.0 && phys[3] >= 0.0);
        prop_assert!(dev[2] >= dev[0] && dev[3] >= dev[1]);
        prop_assert_eq!(phys[2], (i64::from(dev[2]) - i64::from(dev[0])) as f32);
        prop_assert_eq!(phys[3], (i64::from(dev[3]) - i64::from(dev[1])) as f32);
    }

    #[test]
    fn prop_adjacent_siblings_zero_gap_snapping(
        x0 in -500.0f32..500.0f32,
        w1 in 1.0f32..500.0f32,
        w2 in 1.0f32..500.0f32,
        dpr in prop_oneof![Just(1.0f32), Just(1.25), Just(1.5), Just(1.75), Just(2.0), Just(2.5)],
    ) {
        let sf = ScaleFactor::new(dpr);
        let (_, d1) = sf.snap_rect(LogicalRect::new(px(x0), px(0.0), px(w1), px(20.0)));
        let (_, d2) = sf.snap_rect(LogicalRect::new(px(x0 + w1), px(0.0), px(w2), px(20.0)));
        prop_assert_eq!(d1[2], d2[0]);
    }

    #[test]
    fn prop_css_corner_radii_and_sdf_invariants(
        w in 0.01f32..2000.0f32,
        h in 0.01f32..2000.0f32,
        r0 in any_f32(),
        r1 in any_f32(),
        r2 in any_f32(),
        r3 in any_f32(),
    ) {
        let nr = normalize_corner_radii([r0, r1, r2, r3], w, h);
        prop_assert!(nr.iter().all(|&v| v.is_finite() && v >= 0.0));
        let eps = (w.max(h) * 1e-5).max(1e-4);
        prop_assert!(nr[0] + nr[1] <= w + eps);
        prop_assert!(nr[2] + nr[3] <= w + eps);
        prop_assert!(nr[0] + nr[3] <= h + eps);
        prop_assert!(nr[1] + nr[2] <= h + eps);
        let center_sd = sd_rounded_rect([0.0, 0.0], [w * 0.5, h * 0.5], [r0, r1, r2, r3]);
        prop_assert!(center_sd.is_finite() && center_sd < 0.0);
        let far_sd = sd_rounded_rect([w + 10.0, h + 10.0], [w * 0.5, h * 0.5], [r0, r1, r2, r3]);
        prop_assert!(far_sd.is_finite() && far_sd > 0.0);
    }

    #[test]
    fn prop_affine_and_transform_style_pivot_and_inverse(
        ox in -200.0f32..200.0f32,
        oy in -200.0f32..200.0f32,
        w in 1.0f32..400.0f32,
        h in 1.0f32..400.0f32,
        tx in -200.0f32..200.0f32,
        ty in -200.0f32..200.0f32,
        sx in 0.1f32..5.0f32,
        sy in 0.1f32..5.0f32,
        rot in -std::f32::consts::PI..std::f32::consts::PI,
        qx in -200.0f32..200.0f32,
        qy in -200.0f32..200.0f32,
    ) {
        let rect = LogicalRect::new(px(ox), px(oy), px(w), px(h));
        let ts = TransformStyle {
            translate: LogicalPoint::new(px(tx), px(ty)),
            scale: Vec2::new(sx, sy),
            rotate_rad: rot,
            pivot_norm: Vec2::new(0.5, 0.5),
        };
        let aff = ts.to_affine(rect);
        let pivot = rect.center();
        let tp = aff.transform_point(pivot);
        prop_assert!((tp.x.0 - (pivot.x.0 + tx)).abs() < 1e-3);
        prop_assert!((tp.y.0 - (pivot.y.0 + ty)).abs() < 1e-3);
        let inv = aff.inverse().expect("invertible");
        let rt = inv.transform_point(aff.transform_point(LogicalPoint::new(px(qx), px(qy))));
        prop_assert!((rt.x.0 - qx).abs() < 1e-2);
        prop_assert!((rt.y.0 - qy).abs() < 1e-2);
        let aabb = aff.transform_rect(rect);
        for (cx, cy) in [
            (ox, oy),
            (ox + w, oy),
            (ox, oy + h),
            (ox + w, oy + h),
        ] {
            let [px_, py_] = aff.transform_xy(cx, cy);
            prop_assert!(px_ >= aabb.origin.x.0 - 1e-3 && px_ <= aabb.right().0 + 1e-3);
            prop_assert!(py_ >= aabb.origin.y.0 - 1e-3 && py_ <= aabb.bottom().0 + 1e-3);
        }
    }

    #[test]
    fn prop_color_premul_and_lerp_invariants(
        c0 in any_f32(),
        c1 in any_f32(),
        c2 in any_f32(),
        a in any_f32(),
        t in any_f32(),
    ) {
        let col = Color::srgb(c0, c1, c2, a);
        let p = col.to_premul_linear();
        prop_assert!(p.iter().all(|v| v.is_finite() && v.to_bits() != 0x8000_0000));
        prop_assert!(p[3] >= 0.0 && p[3] <= 1.0);
        prop_assert!(p[0] >= 0.0 && p[0] <= p[3] + 1e-6);
        prop_assert!(p[1] >= 0.0 && p[1] <= p[3] + 1e-6);
        prop_assert!(p[2] >= 0.0 && p[2] <= p[3] + 1e-6);

        let mixed = col.lerp(Color::WHITE, t).to_premul_linear();
        prop_assert!(mixed.iter().all(|v| v.is_finite() && v.to_bits() != 0x8000_0000));
        prop_assert!(mixed[3] >= 0.0 && mixed[3] <= 1.0);
        prop_assert!(mixed[0] <= mixed[3] + 1e-6 && mixed[1] <= mixed[3] + 1e-6 && mixed[2] <= mixed[3] + 1e-6);

        let blended = blend_over(col, Color::hex(0x18181C)).to_premul_linear();
        prop_assert!(blended.iter().all(|v| v.is_finite()));
        prop_assert!(blended[3] >= 0.0 && blended[3] <= 1.0);
        let lum = relative_luminance(col);
        prop_assert!(lum.is_finite() && (0.0..=1.0).contains(&lum));
        let cr = wcag_contrast_ratio(col, Color::BLACK);
        prop_assert!(cr.is_finite() && (1.0..=21.001).contains(&cr));

        let lin = srgb_f32_to_linear(c0);
        prop_assert!(lin.is_finite() && (0.0..=1.0).contains(&lin) && lin.to_bits() != 0x8000_0000);
    }

    #[test]
    fn prop_analytic_spring_bounds_and_convergence(
        k in any_f64(),
        c in any_f64(),
        m in any_f64(),
        from in -1e6f64..1e6f64,
        to in -1e6f64..1e6f64,
        v0 in -1e4f64..1e4f64,
        t in 0.0f64..35.0f64,
    ) {
        let sp = AnalyticSpring::new(SpringConfig::new(k, c, m), from, to, v0);
        prop_assert!(sp.settle_duration().is_finite());
        prop_assert!(sp.settle_duration() >= 0.0 && sp.settle_duration() <= 30.0);
        let (p0, vel0) = sp.sample(0.0);
        prop_assert!((p0 - from).abs() < 1e-6 && (vel0 - v0).abs() < 1e-6);
        let (pt, vt) = sp.sample(t);
        prop_assert!(pt.is_finite() && vt.is_finite());
        let (pend, vend) = sp.sample(sp.settle_duration());
        prop_assert_eq!(pend, to);
        prop_assert_eq!(vend, 0.0);
    }

    #[test]
    fn prop_easing_and_timeline_scale_non_negative_and_reduce_motion(
        x1 in any_f32(),
        y1 in -2.0f32..2.0f32,
        x2 in any_f32(),
        y2 in -2.0f32..2.0f32,
        t in any_f32(),
        dur in 0.0f64..2.0f64,
        dt in 0.0f64..5.0f64,
        reduce in any::<bool>(),
    ) {
        for e in [
            Easing::Linear,
            Easing::EaseIn,
            Easing::EaseOut,
            Easing::EaseInOut,
            Easing::CubicBezier(x1, y1, x2, y2),
        ] {
            prop_assert!((e.eval(0.0) - 0.0).abs() < 1e-4);
            prop_assert!((e.eval(1.0) - 1.0).abs() < 1e-4);
            prop_assert!(e.eval(t).is_finite());
        }
        let mut app = App::new();
        let wid = app.create_window("tl", LogicalSize::new(px(100.0), px(100.0)), ScaleFactor::ONE);
        let root = app.window(wid).unwrap().root();
        let mut tl = AnimationTimeline::new();
        tl.set_reduce_motion(reduce);
        let h1 = tl.start_scalar(
            Some(root),
            PropertyKind::ScaleX,
            1.0,
            0.0,
            TransitionCurve::Spring(SpringConfig::new(500.0, 2.0, 1.0)),
            0.0,
        );
        let _h2 = tl.start_scalar(
            Some(root),
            PropertyKind::ScaleX,
            1.0,
            0.0,
            TransitionCurve::Timed {
                duration_s: dur,
                easing: Easing::EaseOut,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        prop_assert!(tl.value(h1).is_none());
        tl.advance(dt);
        let snap = tl.node_motion(root);
        prop_assert!(snap.scale.x >= 0.0 && snap.scale.x.is_finite());
        let slot = GpuMotionSlot::from_snapshot_scaled(snap, Vec2::new(50.0, 50.0), 1.5);
        prop_assert!(slot.affine().is_finite() && (0.0..=1.0).contains(&slot.opacity()));
        if reduce || dur <= 0.0 {
            prop_assert!((snap.scale.x - 0.0).abs() < 1e-5);
        }
    }

    #[test]
    fn prop_corner_radii_sanitization(a in any_f32(), b in any_f32(), c in any_f32(), d in any_f32()) {
        let cr = CornerRadii::new(px(a), px(b), px(c), px(d));
        let arr = cr.to_array();
        prop_assert!(arr.iter().all(|&v| v.is_finite() && v >= 0.0));
    }
}

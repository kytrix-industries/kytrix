#![cfg(target_os = "macos")]

use std::sync::Arc;

use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    chart::{
        ActiveBarGlow, ActiveBarGlowShape, BarInstance, ChartContent, ChartLayer, PolylineLayer,
    },
    color::Color,
    controls::feedback::BrandLoader,
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::CanvasRoot,
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    resources::{DecodedImage, ImageContent, ImageFit, ResourceId},
    style::{LayoutStyle, ShadowStyle, VisualStyle},
    text::shaper::TextStyle,
    theme::{TextRole, Theme},
    tree::ImageNodeId,
};

#[test]
fn metal_all_nine_pipelines_hw_sw_swizzle_and_motion_equivalence() {
    let build_and_render = |backend: HeadlessBackend| {
        let mut h = HeadlessApp::new(backend);
        let win = h
            .create_window(
                "metal-9-psos",
                LogicalSize::new(px(320.0), px(240.0)),
                ScaleFactor::new(2.0),
            )
            .expect("metal window");
        {
            let w = h.window_mut(win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());

            let _red = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(8.0), px(8.0))
                    .size(px(40.0), px(40.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0xEF4444))
                    .with_radius(px(4.0)),
            );
            let _blue = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(56.0), px(8.0))
                    .size(px(40.0), px(40.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x3B82F6))
                    .with_border(px(1.0), Color::WHITE)
                    .with_shadow(ShadowStyle {
                        offset: LogicalPoint::new(px(0.0), px(2.0)),
                        blur: px(6.0),
                        spread: px(0.0),
                        color: Color::rgba8(0, 0, 0, 140),
                    }),
            );
            let _glass = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(24.0), px(24.0))
                    .size(px(80.0), px(48.0)),
                VisualStyle::default()
                    .with_background(Color::rgba8(30, 41, 59, 140))
                    .with_radius(px(8.0))
                    .with_backdrop_blur(px(10.0)),
            );
            let layer_box = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(112.0), px(8.0))
                    .size(px(44.0), px(44.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x22C55E))
                    .with_opacity(0.6),
            );
            ctx.window.animate_scalar(
                Some(layer_box),
                PropertyKind::Opacity,
                0.6,
                0.6,
                TransitionCurve::Timed {
                    duration_s: 1.0,
                    easing: Easing::Linear,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
            let _ = ctx.mount_text(
                root,
                "BTC 98,432.50",
                TextRole::ControlLabel,
                ctx.theme.palette.text_primary,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(164.0), px(12.0)),
            );
            let _ = Icon::new(IconName::ChartCandles)
                .size(px(16.0))
                .mount(&mut ctx, root);

            let img = Arc::new(DecodedImage::from_srgb_rgba8(
                4,
                4,
                [245u8, 158, 11, 255].repeat(16),
            ));
            let _ = ctx
                .window
                .create_image(
                    root,
                    ImageNodeId(1),
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(168.0), px(40.0))
                        .size(px(32.0), px(32.0)),
                    VisualStyle::default().with_radius(px(4.0)),
                    ImageContent::new(ResourceId(9901), img).with_fit(ImageFit::Cover),
                )
                .expect("img");

            BrandLoader::new(px(28.0)).mount(&mut ctx, root);

            let mut content = ChartContent::default();
            content.layers.push(ChartLayer::Bars(vec![
                BarInstance::candle(10.0, 6.0, 30.0, 50.0, 20.0, 60.0, Color::hex(0x3CCB8C)),
                BarInstance::candle(22.0, 6.0, 40.0, 25.0, 18.0, 55.0, Color::hex(0xEF6E78)),
            ]));
            content.layers.push(ChartLayer::Polyline(
                PolylineLayer::new(
                    vec![
                        LogicalPoint::new(px(6.0), px(40.0)),
                        LogicalPoint::new(px(36.0), px(20.0)),
                    ],
                    px(2.0),
                    Color::hex(0x7DA5D8),
                )
                .with_glow(4.0, 0.35),
            ));
            content.layers.push(ChartLayer::ActiveGlow(ActiveBarGlow {
                shape: ActiveBarGlowShape::SolidCandle {
                    x_center: 22.0,
                    body_width: 6.0,
                    open_y: 40.0,
                    close_y: 25.0,
                    wick_width: 1.5,
                    wick_top: 18.0,
                    wick_bottom: 55.0,
                },
                color: Color::hex(0x3CCB8C),
                inner_sigma: 2.0,
                outer_sigma: 6.0,
                inner_alpha: 0.45,
                outer_alpha: 0.25,
            }));
            ctx.mount_chart(
                root,
                content,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(8.0), px(120.0))
                    .size(px(180.0), px(96.0)),
            );
        }

        let first = h.step_window(win, 16.0).expect("first step");
        assert!(first.render_stats.backend_name.starts_with("Metal("));
        assert!(!first.render_stats.backend_name.eq_ignore_ascii_case("wgpu"));
        assert!(first.render_stats.draw_calls >= 4);
        assert!(first.render_stats.chart_triangles >= 2);
        let tel = h.gpu_telemetry(win).expect("telemetry");
        assert_eq!(tel.command_allocators, 3);
        assert!(tel.max_in_flight <= 3);
        assert!(tel.last_gpu_time_us >= 0.0);

        let img = h.readback(win).expect("readback");
        assert_eq!((img.width, img.height), (640, 480));
        let red_px = img.pixel_at(32, 32);
        let blue_px = img.pixel_at(150, 32);
        assert!(
            red_px[0] > red_px[2] + 80,
            "B<->R swizzle check failed for red quad: {red_px:?}"
        );
        assert!(
            blue_px[2] > blue_px[0] + 80,
            "B<->R swizzle check failed for blue quad: {blue_px:?}"
        );

        let amber_px = img.pixel_at(368, 112);
        assert!(amber_px[0] > 180 && amber_px[1] > 100 && amber_px[2] < 80);

        let rebuilds_before = h.batch_rebuilds(win);
        let mot_step = h.step_window(win, 16.0).expect("motion step");
        assert!(mot_step.motion_only_update);
        assert_eq!(h.batch_rebuilds(win), rebuilds_before);
        let img_mot = h.readback(win).expect("motion readback");
        let eq_diff = img.diff(&img_mot, 2).expect("motion equivalence diff");
        assert!(
            eq_diff.differing_ratio() < 0.01,
            "motion_only equivalence diff too high: {eq_diff:?}"
        );

        h.resize_window(
            win,
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::new(2.0),
        );
        let _ = h.step_window(win, 16.0).expect("grow resize");
        h.resize_window(
            win,
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::new(2.0),
        );
        let _ = h.step_window(win, 16.0).expect("shrink resize");
        h.trim_idle_resources(win).expect("trim idle");

        img
    };

    let hw = build_and_render(HeadlessBackend::Hardware);
    let sw = build_and_render(HeadlessBackend::Software);
    let diff = hw.diff(&sw, 6).expect("hw vs sw diff");
    assert!(
        diff.differing_ratio() < 0.02,
        "Hardware vs Software Metal parity exceeded 2%: {diff:?}"
    );
}

#[test]
fn mac_fonts_targeted_loading_and_custom_fallback() {
    use ui::text::shaper::TextShaper;

    let mut shaper = TextShaper::new();
    let style = TextStyle::default();
    let latin = shaper.shape("Kytrix Metal 123.45", &[], &style, None);
    let cjk = shaper.shape("永续合约 深度图", &[], &style, None);
    let mono = shaper.shape(
        "0xdeadbeef",
        &[],
        &TextStyle {
            font_family: "Menlo".into(),
            ..style.clone()
        },
        None,
    );
    assert!(latin.width > 0.0);
    assert!(cjk.width > 0.0);
    assert!(mono.width > 0.0);
    assert!(!shaper.system_fonts_loaded());

    let custom = shaper.shape(
        "Fallback probe",
        &[],
        &TextStyle {
            font_family: "Zapfino".into(),
            ..style
        },
        None,
    );
    assert!(custom.width > 0.0);
    assert!(shaper.system_fonts_loaded());
}

#[test]
fn metal_backdrop_hash_root_prefix_and_cache_eviction() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let win = h
        .create_window(
            "metal-bd-cache",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("bd window");
    let blur_node = {
        let w = h.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let valid_img = Arc::new(DecodedImage::from_srgb_rgba8(4, 4, vec![255u8; 64]));
        let bad_img = Arc::new(DecodedImage {
            width: 4,
            height: 4,
            pixels: valid_img.pixels.slice(..3),
        });
        let _ = ctx
            .window
            .create_image(
                root,
                ImageNodeId(1),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(8.0), px(8.0))
                    .size(px(32.0), px(32.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(8801), valid_img).with_fit(ImageFit::Fill),
            )
            .expect("valid img");
        let _ = ctx
            .window
            .create_image(
                root,
                ImageNodeId(2),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(48.0), px(8.0))
                    .size(px(32.0), px(32.0)),
                VisualStyle::default(),
                ImageContent::new(ResourceId(8802), bad_img).with_fit(ImageFit::Fill),
            )
            .expect("bad img");
        ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(300.0), px(220.0)),
            VisualStyle::default()
                .with_background(Color::rgba8(30, 41, 59, 140))
                .with_backdrop_blur(px(6.0)),
        )
    };
    let first = h.step_window(win, 16.0).expect("first bd frame");
    assert!(!first.render_stats.skipped);

    for step in 1..=9u32 {
        if step == 9 {
            h.resize_window(
                win,
                LogicalSize::new(px(900.0), px(900.0)),
                ScaleFactor::ONE,
            );
        }
        let w = h.window_mut(win).expect("w");
        w.set_visual_style(
            blur_node,
            VisualStyle::default()
                .with_background(Color::rgba8(30, 41, 59, 140))
                .with_backdrop_blur(px(6.0 + step as f32)),
        )
        .expect("update blur");
        let st = h.step_window(win, 16.0).expect("evict step");
        assert!(!st.render_stats.skipped);
    }

    let win2 = h
        .create_window(
            "metal-bd-nonstatic-prefix",
            LogicalSize::new(px(200.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win2");
    {
        let w = h.window_mut(win2).expect("w2");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let anim_quad = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(8.0), px(8.0))
                .size(px(24.0), px(24.0)),
            VisualStyle::default().with_background(Color::hex(0xEF4444)),
        );
        ctx.window.animate_scalar(
            Some(anim_quad),
            PropertyKind::TranslateX,
            0.0,
            4.0,
            TransitionCurve::Timed {
                duration_s: 1.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(40.0), px(8.0))
                .size(px(64.0), px(64.0)),
            VisualStyle::default()
                .with_background(Color::rgba8(30, 41, 59, 140))
                .with_backdrop_blur(px(8.0)),
        );
    }
    let st2 = h.step_window(win2, 16.0).expect("non-static prefix");
    assert!(!st2.render_stats.skipped);
}

#[test]
fn metal_layer_scissors_glow_and_loader_degenerate_aabbs() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let win = h
        .create_window(
            "metal-layer-aabb",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("layer window");
    {
        let w = h.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let layer = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(10.0), px(10.0))
                .size(px(160.0), px(120.0)),
            VisualStyle::default().with_opacity(0.75),
        );
        let mut content = ChartContent::default();
        content.layers.push(ChartLayer::ActiveGlow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SolidCandle {
                x_center: 22.0,
                body_width: 6.0,
                open_y: 40.0,
                close_y: 25.0,
                wick_width: 1.5,
                wick_top: 18.0,
                wick_bottom: 55.0,
            },
            color: Color::hex(0x3CCB8C),
            inner_sigma: 2.0,
            outer_sigma: 6.0,
            inner_alpha: 0.45,
            outer_alpha: 0.25,
        }));
        content.layers.push(ChartLayer::ActiveGlow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SolidCandle {
                x_center: 40.0,
                body_width: 6.0,
                open_y: 40.0,
                close_y: 25.0,
                wick_width: 1.5,
                wick_top: 18.0,
                wick_bottom: 55.0,
            },
            color: Color::srgb(1.0, 1.0, 1.0, 0.00005),
            inner_sigma: 2.0,
            outer_sigma: 6.0,
            inner_alpha: 0.45,
            outer_alpha: 0.25,
        }));
        ctx.mount_chart(
            layer,
            content,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(8.0), px(8.0))
                .size(px(120.0), px(80.0)),
        );
        let loader = BrandLoader::new(px(24.0)).mount(&mut ctx, layer);
        ctx.window.animate_scalar(
            Some(loader),
            PropertyKind::Opacity,
            0.0,
            0.0,
            TransitionCurve::Timed {
                duration_s: 1.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Once,
            },
            0.0,
        );
    }
    let st = h.step_window(win, 16.0).expect("layer step");
    assert!(!st.render_stats.skipped);
}

#[test]
fn metal_ambient_cache_trim_idle_resources() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let win = h
        .create_window(
            "metal-ambient-trim",
            LogicalSize::new(px(1200.0), px(1200.0)),
            ScaleFactor::ONE,
        )
        .expect("ambient window");
    {
        let w = h.window_mut(win).expect("w");
        let theme = Theme::dark();
        w.set_canvas_backdrop(Some(theme.circadian_backdrop(12.0 * 60.0)));
        let mut ctx = UiContext::new(w, theme);
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(12.0), px(12.0))
                .size(px(40.0), px(40.0)),
            VisualStyle::default().with_background(Color::hex(0x3B82F6)),
        );
    }
    let _ = h.step_window(win, 16.0).expect("1200 step");
    h.resize_window(
        win,
        LogicalSize::new(px(200.0), px(200.0)),
        ScaleFactor::ONE,
    );
    let _ = h.step_window(win, 16.0).expect("200 step");
    h.trim_idle_resources(win).expect("trim ambient cache");
}

#[test]
fn metal_push_pop_layer_tight_scissor_tbdr_border_clean() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let win = h
        .create_window(
            "metal-tbdr-layer-border",
            LogicalSize::new(px(256.0), px(192.0)),
            ScaleFactor::ONE,
        )
        .expect("tbdr window");
    let child = {
        let w = h.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        ctx.window.set_clear_color(Color::rgba8(0, 0, 0, 0));
        let root = ctx.window.root();
        let layer = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(256.0), px(192.0)),
            VisualStyle::default().with_opacity(0.6),
        );
        ctx.mount_box(
            layer,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(10.0), px(10.0))
                .size(px(180.0), px(140.0)),
            VisualStyle::default().with_background(Color::hex(0xEF4444)),
        )
    };
    let _ = h.step_window(win, 16.0).expect("big layer frame");
    let rb1 = h.readback(win).expect("rb1");
    assert!(rb1.pixel_at(50, 50)[0] > 180);

    {
        let w = h.window_mut(win).expect("w");
        w.set_layout_style(
            child,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(90.0), px(70.0))
                .size(px(20.0), px(20.0)),
        )
        .expect("shrink layer child");
    }
    let _ = h.step_window(win, 16.0).expect("small layer frame");
    let rb2 = h.readback(win).expect("rb2");
    for y in 0..rb2.height {
        for x in 0..rb2.width {
            if !(88..112).contains(&x) || !(68..92).contains(&y) {
                assert_eq!(
                    rb2.pixel_at(x, y),
                    [0, 0, 0, 0],
                    "layer border/stale texel bleed at ({x}, {y}): {:?}",
                    rb2.pixel_at(x, y)
                );
            }
        }
    }
    assert!(rb2.pixel_at(100, 80)[0] > 180);
}

#[test]
fn metal_boundary_dimensions_clamp_resize_thrash_and_trim() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let win = h
        .create_window(
            "metal-boundaries",
            LogicalSize::new(px(1.0), px(1.0)),
            ScaleFactor::ONE,
        )
        .expect("1x1 window");
    let panel = {
        let w = h.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().fill());
        let _ = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(1.0), px(1.0)),
            VisualStyle::default().with_background(Color::hex(0x22C55E)),
        );
        ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(20.0), px(20.0))
                .size(px(80.0), px(60.0)),
            VisualStyle::default()
                .with_background(Color::rgba8(30, 41, 59, 140))
                .with_backdrop_blur(px(8.0)),
        )
    };
    let _ = panel;
    let _ = h.step_window(win, 16.0).expect("1x1 step");
    let rb_1x1 = h.readback(win).expect("1x1 rb");
    assert_eq!((rb_1x1.width, rb_1x1.height), (1, 1));

    h.resize_window(
        win,
        LogicalSize::new(px(0.0), px(0.0)),
        ScaleFactor::new(0.0),
    );
    let _ = h.step_window(win, 16.0).expect("0x0 clamp");
    let rb_zero = h.readback(win).expect("0x0 rb");
    assert_eq!((rb_zero.width, rb_zero.height), (1, 1));

    h.resize_window(
        win,
        LogicalSize::new(px(333.0), px(197.0)),
        ScaleFactor::ONE,
    );
    let _ = h.step_window(win, 16.0).expect("333x197 step");
    let rb_odd = h.readback(win).expect("333x197 rb");
    assert_eq!((rb_odd.width, rb_odd.height), (333, 197));

    h.resize_window(
        win,
        LogicalSize::new(px(16384.0 + 500.0), px(32.0)),
        ScaleFactor::ONE,
    );
    let _ = h.step_window(win, 16.0).expect("wide clamp step");
    let rb_wide = h.readback(win).expect("wide clamp rb");
    assert_eq!((rb_wide.width, rb_wide.height), (16384, 32));

    h.resize_window(
        win,
        LogicalSize::new(px(32.0), px(16384.0 + 500.0)),
        ScaleFactor::ONE,
    );
    let _ = h.step_window(win, 16.0).expect("tall clamp step");
    let rb_tall = h.readback(win).expect("tall clamp rb");
    assert_eq!((rb_tall.width, rb_tall.height), (32, 16384));

    h.resize_window(
        win,
        LogicalSize::new(px(16384.0 + 500.0), px(16384.0 + 500.0)),
        ScaleFactor::ONE,
    );
    let st_max = h.step_window(win, 16.0).expect("max clamp step");
    assert!(!st_max.render_stats.skipped);

    for i in 0..20u32 {
        let w = 64.0 + ((i * 73) % 900) as f32;
        let hh = 64.0 + ((i * 137) % 700) as f32;
        h.resize_window(win, LogicalSize::new(px(w), px(hh)), ScaleFactor::ONE);
        let _ = h.step_window(win, 16.0).expect("thrash step");
    }
    h.resize_window(
        win,
        LogicalSize::new(px(333.0), px(197.0)),
        ScaleFactor::ONE,
    );
    let _ = h.step_window(win, 16.0).expect("shrink bd without trim");
    let rb_after_shrink = h.readback(win).expect("rb shrink");
    assert_eq!((rb_after_shrink.width, rb_after_shrink.height), (333, 197));
    h.trim_idle_resources(win).expect("trim idle");
}

#[test]
fn metal_frame_ring_140_frames_alternating_full_motion_partial_steady_state() {
    let mut h = HeadlessApp::new(HeadlessBackend::Auto);
    let win = h
        .create_window(
            "metal-ring-140",
            LogicalSize::new(px(320.0), px(240.0)),
            ScaleFactor::ONE,
        )
        .expect("ring window");
    let mut_box = {
        let w = h.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let anim = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(8.0), px(8.0))
                .size(px(24.0), px(24.0)),
            VisualStyle::default().with_background(Color::hex(0x3B82F6)),
        );
        let mut_b = ctx.mount_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(80.0), px(80.0))
                .size(px(24.0), px(24.0)),
            VisualStyle::default().with_background(Color::hex(0xEF4444)),
        );
        ctx.window.animate_scalar(
            Some(anim),
            PropertyKind::TranslateX,
            0.0,
            120.0,
            TransitionCurve::Timed {
                duration_s: 10.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Infinite,
            },
            0.0,
        );
        mut_b
    };

    let _ = h.step_window(win, 16.0).expect("warmup");
    let mut reallocs_after_warmup = 0;
    for f in 0..140u32 {
        if f % 5 == 0 {
            let c = if f % 10 == 0 {
                Color::hex(0xEF4444)
            } else {
                Color::hex(0xF59E0B)
            };
            h.window_mut(win)
                .expect("w")
                .set_visual_style(mut_box, VisualStyle::default().with_background(c))
                .expect("style update");
        }
        if f % 15 == 0 {
            let sz = if f % 30 == 0 { 320.0 } else { 324.0 };
            h.resize_window(win, LogicalSize::new(px(sz), px(240.0)), ScaleFactor::ONE);
        }
        let st = h.step_window(win, 16.0).expect("stress frame");
        assert!(!st.render_stats.skipped);
        if f == 3 {
            reallocs_after_warmup = h.gpu_telemetry(win).expect("tel").upload_arena_reallocs;
        }
    }
    let _ = h.readback(win).expect("drain readback");
    let tel = h.gpu_telemetry(win).expect("final telemetry");
    assert_eq!(tel.command_allocators, 3);
    assert!(tel.max_in_flight <= 3);
    assert!(tel.last_gpu_time_us.is_finite());
    assert_eq!(tel.upload_arena_reallocs, reallocs_after_warmup);
    assert!(tel.partial_scissor_frames > 0);
    assert!(tel.full_render_frames > 0);
}

#[test]
fn metal_ambient_backdrop_without_blurs_hw_sw_and_toggle() {
    let run_mode = |backend: HeadlessBackend| {
        let mut h = HeadlessApp::new(backend);
        let win = h
            .create_window(
                "metal-ambient-only",
                LogicalSize::new(px(160.0), px(120.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        {
            let w = h.window_mut(win).expect("w");
            let theme = Theme::dark();
            w.set_canvas_backdrop(Some(theme.circadian_backdrop(12.0 * 60.0)));
            let mut ctx = UiContext::new(w, theme);
            let root = ctx.window.root();
            let _ = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(16.0), px(16.0))
                    .size(px(32.0), px(32.0)),
                VisualStyle::default().with_background(Color::hex(0x22C55E)),
            );
        }
        let scene = h.inspect_scene(win).expect("scene");
        assert_eq!(scene.backdrop_blur_count, 0);
        let st1 = h.step_window(win, 16.0).expect("ambient step");
        assert!(!st1.render_stats.skipped);
        assert!(st1.render_stats.draw_calls >= 1);
        let rb_amb = h.readback(win).expect("ambient readback");

        h.window_mut(win).expect("w").set_canvas_backdrop(None);
        let st2 = h.step_window(win, 16.0).expect("clear ambient");
        assert!(!st2.render_stats.skipped);

        let theme = Theme::dark();
        h.window_mut(win)
            .expect("w")
            .set_canvas_backdrop(Some(theme.circadian_backdrop(12.0 * 60.0)));
        let st3 = h.step_window(win, 16.0).expect("re-enable ambient");
        assert!(!st3.render_stats.skipped);
        let rb_re = h.readback(win).expect("re-enable readback");
        let eq = rb_amb.diff(&rb_re, 2).expect("ambient toggle eq");
        assert!(eq.differing_ratio() < 0.01);
        rb_amb
    };

    let hw = run_mode(HeadlessBackend::Hardware);
    let sw = run_mode(HeadlessBackend::Software);
    let diff = hw.diff(&sw, 6).expect("hw vs sw ambient diff");
    assert!(diff.differing_ratio() < 0.02);
}

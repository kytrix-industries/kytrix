use std::sync::Arc;

use ui::{
    color::Color,
    controls::feedback::BrandLoader,
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalSize, ScaleFactor, px},
    resources::{DecodedImage, ImageContent, ResourceId},
    style::{LayoutStyle, VisualStyle},
    text::shaper::{TextShaper, TextStyle},
    theme::Theme,
};

fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    sum as f64 / (a.len() as f64 * 255.0)
}

#[test]
fn metal_hardware_vs_software_parity_psos_ring_and_resize_trim() {
    let mut hw = HeadlessApp::new(HeadlessBackend::Hardware);
    let mut sw = HeadlessApp::new(HeadlessBackend::Software);

    let amber = Arc::new(DecodedImage::from_srgb_rgba8(
        2,
        2,
        [255, 160, 32, 255].repeat(4),
    ));
    let build_scene = |app: &mut HeadlessApp| {
        let wid = app
            .create_window(
                "metal-parity",
                LogicalSize::new(px(160.0), px(120.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        let anim = {
            let w = app.window_mut(wid).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            let card = ctx.mount_box(
                root,
                LayoutStyle::default().size(px(120.0), px(80.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x222A3A))
                    .with_radius(px(8.0))
                    .with_backdrop_blur(px(8.0)),
            );
            ctx.mount_image(
                card,
                ImageContent::new(ResourceId { 0: 1 }, Arc::clone(&amber)),
                LayoutStyle::default().size(px(24.0), px(24.0)),
                px(0.0),
            );
            BrandLoader::new(px(24.0)).mount(&mut ctx, card);
            card
        };
        let out = app.step_window(wid, 16.0).expect("step");
        assert!(out.render_stats.backend_name.starts_with("Metal"));
        let img = app.readback(wid).expect("rb");
        (wid, anim, img)
    };

    let (hw_wid, hw_anim, hw_img) = build_scene(&mut hw);
    let (sw_wid, _sw_anim, sw_img) = build_scene(&mut sw);
    assert!(mean_abs_diff(&hw_img.pixels, &sw_img.pixels) < 0.02);

    let hw_tel = hw.gpu_telemetry(hw_wid).expect("hw tel");
    assert_eq!(hw_tel.command_allocators, 3);
    assert!(hw_tel.max_in_flight <= 3);

    hw.window_mut(hw_wid).expect("w").animate_scalar(
        Some(hw_anim),
        ui::animation::PropertyKind::Opacity,
        0.5,
        1.0,
        ui::animation::TransitionCurve::Timed {
            duration_s: 1.0,
            easing: ui::animation::Easing::Linear,
            repeat: ui::animation::RepeatMode::Once,
        },
        0.0,
    );
    let _ = hw.step_window(hw_wid, 16.0).expect("motion slot bind");
    let motion_out = hw.step_window(hw_wid, 16.0).expect("motion");
    assert!(motion_out.motion_only_update);

    hw.resize_window(
        hw_wid,
        LogicalSize::new(px(240.0), px(180.0)),
        ScaleFactor::ONE,
    );
    let _ = hw.step_window(hw_wid, 16.0).expect("grow step");
    hw.resize_window(
        hw_wid,
        LogicalSize::new(px(120.0), px(90.0)),
        ScaleFactor::ONE,
    );
    let _ = hw.step_window(hw_wid, 16.0).expect("shrink step");
    hw.trim_idle_resources(hw_wid).expect("trim");
    let _ = sw.step_window(sw_wid, 16.0).expect("sw step");
}

#[test]
fn mac_fonts_targeted_load_and_zapfino_fallback() {
    let mut shaper = TextShaper::new();
    let style = TextStyle::default();
    let s1 = shaper.shape("BTC-USDT Menlo 永续合约", &[], &style, None);
    assert!(s1.width > 0.0);
    assert!(!shaper.system_fonts_loaded());

    let zapf_style = TextStyle {
        font_family: "Zapfino".into(),
        ..TextStyle::default()
    };
    let s2 = shaper.shape("Zapfino Fallback", &[], &zapf_style, None);
    assert!(s2.width > 0.0);
    assert!(shaper.system_fonts_loaded());
}

#[test]
fn metal_backdrop_tbdr_layer_scissors_and_dimension_thrash() {
    let mut hw = HeadlessApp::new(HeadlessBackend::Hardware);
    let mut sw = HeadlessApp::new(HeadlessBackend::Software);

    for (app, label) in [(&mut hw, "hw"), (&mut sw, "sw")] {
        let wid = app
            .create_window(
                label,
                LogicalSize::new(px(333.0), px(197.0)),
                ScaleFactor::ONE,
            )
            .expect("odd dim win");
        {
            let w = app.window_mut(wid).expect("w");
            let theme = Theme::dark();
            w.set_canvas_backdrop(Some(theme.circadian_backdrop(720.0)));
            let mut ctx = UiContext::new(w, theme);
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            for i in 0..10 {
                ctx.mount_box(
                    root,
                    LayoutStyle::default().size(px(30.0), px(16.0)),
                    VisualStyle::default()
                        .with_background(Color::rgba8(24, 32, 48, 220))
                        .with_backdrop_blur(px(8.0)),
                );
                if i == 0 {
                    let hidden_loader = ctx.mount_box(
                        root,
                        LayoutStyle::default().size(px(20.0), px(20.0)),
                        VisualStyle::default().with_opacity(0.0),
                    );
                    BrandLoader::new(px(16.0)).mount(&mut ctx, hidden_loader);
                }
            }
        }
        let _ = app.step_window(wid, 16.0).expect("render");
        for step in 0..20u32 {
            let w = 64.0 + ((step * 37) % 240) as f32;
            let h = 64.0 + ((step * 29) % 160) as f32;
            app.resize_window(wid, LogicalSize::new(px(w), px(h)), ScaleFactor::ONE);
            let _ = app.step_window(wid, 16.0).expect("step thrash");
        }
        app.resize_window(wid, LogicalSize::new(px(1.0), px(1.0)), ScaleFactor::ONE);
        let _ = app.step_window(wid, 16.0).expect("1x1 step");
        app.trim_idle_resources(wid).expect("trim");
    }

    let hw_w = hw
        .create_window(
            "amb-hw",
            LogicalSize::new(px(120.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("hw amb");
    let sw_w = sw
        .create_window(
            "amb-sw",
            LogicalSize::new(px(120.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("sw amb");
    for (app, wid) in [(&mut hw, hw_w), (&mut sw, sw_w)] {
        let w = app.window_mut(wid).expect("w");
        let theme = Theme::dark();
        w.set_canvas_backdrop(Some(theme.circadian_backdrop(720.0)));
        let mut ctx = UiContext::new(w, theme);
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        ctx.mount_box(
            root,
            LayoutStyle::default().size(px(80.0), px(80.0)),
            VisualStyle::default().with_background(Color::hex(0x1E293B)),
        );
    }
    let _ = hw.step_window(hw_w, 16.0).expect("hw amb step");
    let _ = sw.step_window(sw_w, 16.0).expect("sw amb step");
    let hw_rb = hw.readback(hw_w).expect("hw rb");
    let sw_rb = sw.readback(sw_w).expect("sw rb");
    assert!(mean_abs_diff(&hw_rb.pixels, &sw_rb.pixels) < 0.02);
}

use std::sync::Arc;

use ui_core::{
    chart::{BarInstance, ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    render::RgbaImage,
    style::{LayoutStyle, RimLightStyle, VisualStyle},
    tree::{ChartNodeId, NodeKind},
};

fn luma_at(img: &RgbaImage, x: u32, y: u32) -> f32 {
    let idx = ((y * img.width + x) * 4) as usize;
    let r = img.pixels[idx] as f32;
    let g = img.pixels[idx + 1] as f32;
    let b = img.pixels[idx + 2] as f32;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn render_rim_scene(backend: HeadlessBackend) -> RgbaImage {
    let mut app = HeadlessApp::new(backend);
    let win = app
        .create_window(
            "rim-test",
            LogicalSize::new(px(240.0), px(160.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    {
        let w = app.window_mut(win).expect("window");
        w.clear_color = Color::hex(0x090A0C);
        let root = w.tree.root();
        let _ = w
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().fill()));
        let rim = RimLightStyle::new(
            120.0,
            Color::srgb(1.0, 1.0, 1.0, 0.80),
            Color::srgb(1.0, 1.0, 1.0, 0.52),
            Color::srgb(0.90, 0.93, 0.96, 0.08),
            Color::srgb(1.0, 1.0, 1.0, 0.04),
            64.0,
        );
        w.tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(20.0), px(20.0))
                        .size(px(200.0), px(120.0)),
                ),
                Arc::new(
                    VisualStyle::default()
                        .with_background(Color::srgb(0.075, 0.078, 0.090, 0.82))
                        .with_radius(px(4.0))
                        .with_border(px(1.5), Color::srgb(0.90, 0.93, 0.96, 0.08))
                        .with_rim(rim),
                ),
            )
            .expect("create card");
    }

    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn rim_light_120_deg_corner_arc_peak_and_parity() {
    let cpu = render_rim_scene(HeadlessBackend::CpuReference);
    let gpu = render_rim_scene(HeadlessBackend::WgpuAuto);

    let max_patch_luma = |img: &RgbaImage, cx: u32, cy: u32| -> f32 {
        let mut best = 0.0f32;
        for dy in 0..=3 {
            for dx in 0..=3 {
                best = best.max(luma_at(img, cx + dx, cy + dy));
            }
        }
        best
    };

    for img in [&cpu, &gpu] {
        let tl = max_patch_luma(img, 20, 20);
        let br = max_patch_luma(img, 216, 136);
        let tr = max_patch_luma(img, 216, 20);
        let bl = max_patch_luma(img, 20, 136);
        assert!(tl > br + 15.0, "expected TL ({tl}) brighter than BR ({br})");
        assert!(br > tr + 20.0, "expected BR ({br}) brighter than TR ({tr})");
        assert!(br > bl + 20.0, "expected BR ({br}) brighter than BL ({bl})");
    }

    let diff = cpu.diff(&gpu, 4).expect("diff");
    let ratio = diff.differing_pixels as f32 / diff.total_pixels.max(1) as f32;
    assert!(ratio < 0.03, "cpu vs gpu rim parity mismatch: {diff:?}");
}

fn render_glow_chart(backend: HeadlessBackend) -> RgbaImage {
    let mut app = HeadlessApp::new(backend);
    let win = app
        .create_window(
            "glow-test",
            LogicalSize::new(px(220.0), px(140.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    {
        let w = app.window_mut(win).expect("window");
        w.clear_color = Color::hex(0x090A0C);
        let root = w.tree.root();
        let _ = w
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().fill()));
        let chart = w
            .tree
            .create_node(
                root,
                NodeKind::Chart(ChartNodeId(1)),
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .size(px(220.0), px(140.0)),
                ),
                VisualStyle::default_arc(),
            )
            .expect("create chart");
        let up = Color::hex(0x34E0A1);
        let line_col = Color::hex(0x8AB8F5);
        let mut content = ChartContent::default();
        content.layers.push(ChartLayer::Bars(vec![
            BarInstance::candle(60.0, 12.0, 40.0, 95.0, 28.0, 108.0, up).with_glow(12.0, 0.45),
        ]));
        content.layers.push(ChartLayer::Polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(100.0), px(90.0)),
                    LogicalPoint::new(px(145.0), px(55.0)),
                    LogicalPoint::new(px(190.0), px(40.0)),
                ],
                px(2.0),
                line_col,
            )
            .with_glow(8.0, 0.35),
        ));
        content.layers.push(ChartLayer::Discs(vec![
            DiscInstance::new(LogicalPoint::new(px(190.0), px(40.0)), 3.0, up).with_glow(9.0, 0.40),
        ]));
        w.charts.set(chart, content);
    }

    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn chart_analytic_phosphor_glow_and_parity() {
    let cpu = render_glow_chart(HeadlessBackend::CpuReference);
    let gpu = render_glow_chart(HeadlessBackend::WgpuAuto);

    for img in [&cpu, &gpu] {
        let body = luma_at(img, 60, 68);
        let halo_near = luma_at(img, 70, 68);
        let halo_mid = luma_at(img, 74, 68);
        let bg = luma_at(img, 90, 68);
        assert!(body > 120.0, "candle body bright: {body}");
        assert!(
            halo_near > halo_mid && halo_mid > bg + 1.0,
            "monotonic glow decay failed: near={halo_near} mid={halo_mid} bg={bg}"
        );
    }

    let diff = cpu.diff(&gpu, 6).expect("diff");
    let ratio = diff.differing_pixels as f32 / diff.total_pixels.max(1) as f32;
    assert!(ratio < 0.05, "cpu vs gpu chart glow mismatch: {diff:?}");
}

fn render_backdrop_scene(backend: HeadlessBackend) -> RgbaImage {
    let mut app = HeadlessApp::new(backend);
    let win = app
        .create_window(
            "backdrop-test",
            LogicalSize::new(px(200.0), px(140.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    {
        let w = app.window_mut(win).expect("window");
        w.clear_color = Color::hex(0x090A0C);
        let root = w.tree.root();
        let _ = w
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().fill()));

        for i in 0..10 {
            w.tree
                .create_node(
                    root,
                    NodeKind::Box,
                    Arc::new(
                        LayoutStyle::default()
                            .absolute()
                            .inset_xy(px((i * 20) as f32), px(0.0))
                            .size(px(10.0), px(140.0)),
                    ),
                    Arc::new(VisualStyle::default().with_background(Color::hex(0x38E0B0))),
                )
                .expect("create stripe");
        }

        w.tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(30.0), px(35.0))
                        .size(px(140.0), px(70.0)),
                ),
                Arc::new(
                    VisualStyle::default()
                        .with_backdrop_blur(px(12.0))
                        .with_background(Color::srgb(0.08, 0.09, 0.11, 0.55))
                        .with_radius(px(4.0)),
                ),
            )
            .expect("create card");
    }

    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn backdrop_blur_softens_stripes_on_cpu_and_gpu() {
    let cpu = render_backdrop_scene(HeadlessBackend::CpuReference);
    let gpu = render_backdrop_scene(HeadlessBackend::WgpuAuto);

    let row_contrast = |img: &RgbaImage, y: u32, x0: u32, x1: u32| -> f32 {
        let mut min_l = f32::INFINITY;
        let mut max_l = f32::NEG_INFINITY;
        for x in x0..x1 {
            let l = luma_at(img, x, y);
            min_l = min_l.min(l);
            max_l = max_l.max(l);
        }
        max_l - min_l
    };

    for (label, img) in [("cpu", &cpu), ("gpu", &gpu)] {
        let sharp_outside = row_contrast(img, 10, 40, 160);
        let blurred_inside = row_contrast(img, 70, 50, 150);
        assert!(
            sharp_outside > 120.0,
            "{label}: expected high contrast outside card, got {sharp_outside}"
        );
        assert!(
            blurred_inside < sharp_outside * 0.40,
            "{label}: expected backdrop blur inside card ({blurred_inside}) << outside ({sharp_outside})"
        );
    }
}

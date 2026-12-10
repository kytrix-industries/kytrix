use std::sync::Arc;

use ui_core::{
    chart::{BarInstance, ChartContent, ChartLayer, DiscInstance, PolylineLayer},
    color::Color,
    headless::{HeadlessApp, HeadlessBackend},
    math::{CornerRadii, LogicalPoint, LogicalSize, ScaleFactor, px},
    render::RgbaImage,
    style::{Clip, LayoutStyle, RimLightStyle, ShadowStyle, VisualStyle},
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
            Color::srgb(1.0, 0.99, 0.96, 0.55),
            Color::srgb(1.0, 0.99, 0.96, 0.30),
            Color::srgb(1.0, 1.0, 1.0, 0.05),
            Color::srgb(1.0, 0.99, 0.96, 0.06),
            18.0,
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
                        .with_background(Color::hex(0x2B2A30))
                        .with_radius(px(4.0))
                        .with_border(px(1.5), rim.bottom_hairline)
                        .with_rim(rim),
                ),
            )
            .expect("create card");
    }

    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn rim_light_top_weighted_continuous_and_parity() {
    let cpu = render_rim_scene(HeadlessBackend::CpuReference);
    let gpu = render_rim_scene(HeadlessBackend::WgpuAuto);

    let max_patch_luma = |img: &RgbaImage, cx: u32, cy: u32| -> f32 {
        let mut best = 0.0f32;
        for dy in 0..=2 {
            for dx in 0..=2 {
                best = best.max(luma_at(img, cx + dx, cy + dy));
            }
        }
        best
    };

    for img in [&cpu, &gpu] {
        let top_mid = max_patch_luma(img, 118, 20);
        let top_left = max_patch_luma(img, 26, 20);
        let side_upper = max_patch_luma(img, 20, 40);
        let side_lower = max_patch_luma(img, 20, 120);
        let bottom_mid = max_patch_luma(img, 118, 138);
        assert!(
            (top_mid - top_left).abs() < 8.0,
            "expected continuous top edge: mid={top_mid} left={top_left}"
        );
        assert!(
            top_mid > side_upper + 8.0,
            "expected top edge ({top_mid}) brighter than upper side ({side_upper})"
        );
        assert!(
            side_upper > side_lower + 6.0,
            "expected upper side ({side_upper}) brighter than lower side ({side_lower})"
        );
        assert!(
            side_upper > bottom_mid + 8.0,
            "expected upper side ({side_upper}) brighter than bottom edge ({bottom_mid})"
        );
    }

    let diff = cpu.diff(&gpu, 4).expect("diff");
    let ratio = diff.differing_pixels as f32 / diff.total_pixels.max(1) as f32;
    assert!(ratio < 0.03, "cpu vs gpu rim parity mismatch: {diff:?}");
}

fn render_shadows_with_rounded_clip(backend: HeadlessBackend) -> RgbaImage {
    let mut app = HeadlessApp::new(backend);
    let win = app
        .create_window(
            "shadow-clip-test",
            LogicalSize::new(px(240.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    {
        let w = app.window_mut(win).expect("window");
        w.clear_color = Color::hex(0x46464C);
        let root = w.tree.root();
        let _ = w
            .tree
            .set_layout_style(root, Arc::new(LayoutStyle::default().fill()));
        w.tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(40.0), px(35.0))
                        .size(px(160.0), px(100.0))
                        .clip(Clip::Rounded(CornerRadii::all(px(4.0)))),
                ),
                Arc::new(
                    VisualStyle::default()
                        .with_background(Color::hex(0x64636B))
                        .with_radius(px(4.0))
                        .with_shadow(ShadowStyle {
                            offset: LogicalPoint::new(px(0.0), px(8.0)),
                            blur: px(16.0),
                            spread: px(0.0),
                            color: Color::srgb(0.0, 0.0, 0.0, 0.72),
                        })
                        .with_inner_shadow(ShadowStyle {
                            offset: LogicalPoint::new(px(0.0), px(-4.0)),
                            blur: px(12.0),
                            spread: px(0.0),
                            color: Color::srgb(0.0, 0.0, 0.0, 0.55),
                        }),
                ),
            )
            .expect("create panel");
    }

    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn rounded_clip_preserves_outer_shadow_and_renders_inner_shadow_with_parity() {
    let cpu = render_shadows_with_rounded_clip(HeadlessBackend::CpuReference);
    let gpu = render_shadows_with_rounded_clip(HeadlessBackend::WgpuAuto);

    for (name, img) in [("cpu", &cpu), ("gpu", &gpu)] {
        let far_bg = luma_at(img, 10, 10);
        let below_panel_shadow = luma_at(img, 120, 141);
        assert!(
            below_panel_shadow + 15.0 < far_bg,
            "{name}: expected visible outer drop shadow below rounded-clipped panel: shadow={below_panel_shadow} bg={far_bg}"
        );
        let inner_center = luma_at(img, 120, 75);
        let inner_bottom = luma_at(img, 120, 132);
        assert!(
            inner_bottom + 10.0 < inner_center,
            "{name}: expected inner shadow darkening bottom interior: bottom={inner_bottom} center={inner_center}"
        );
    }

    let diff = cpu.diff(&gpu, 4).expect("diff");
    assert!(
        diff.differing_ratio() < 0.02,
        "cpu vs gpu outer+inner shadow parity failed: {diff:?}"
    );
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

fn render_image_scene(backend: HeadlessBackend) -> RgbaImage {
    let mut app = HeadlessApp::new(backend);
    let win = app
        .create_window(
            "image",
            LogicalSize::new(px(160.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32u32 {
        for x in 0..32u32 {
            let off = ((y * 32 + x) * 4) as usize;
            let checker = ((x / 8) + (y / 8)) % 2 == 0;
            rgba[off] = if checker { 235 } else { 40 };
            rgba[off + 1] = if checker { 95 } else { 195 };
            rgba[off + 2] = if checker { 60 } else { 245 };
            rgba[off + 3] = 255;
        }
    }
    let decoded =
        Arc::new(ui_core::resources::DecodedImage::from_rgba8_unpremultiplied(32, 32, rgba));
    {
        let w = app.window_mut(win).expect("w");
        w.clear_color = Color::hex(0x0B0E14);
        let root = w.tree.root();
        let node = w
            .tree
            .create_node(
                root,
                NodeKind::Image(ui_core::tree::ImageNodeId(1)),
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(20.0), px(20.0))
                        .size(px(120.0), px(80.0)),
                ),
                Arc::new(VisualStyle::default().with_radius(px(8.0))),
            )
            .expect("img node");
        w.images.set(
            node,
            ui_core::resources::ImageContent::new(ui_core::resources::ResourceId(42), decoded)
                .with_fit(ui_core::resources::ImageFit::Cover),
        );
    }
    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn image_pipeline_cpu_vs_wgpu_parity_and_cover_fit() {
    let cpu = render_image_scene(HeadlessBackend::CpuReference);
    let gpu = render_image_scene(HeadlessBackend::WgpuAuto);
    let diff = cpu.diff(&gpu, 6).expect("diff");
    assert!(
        diff.differing_ratio() < 0.02,
        "CPU vs WGPU image parity exceeded 2%: {:?}",
        diff
    );
    let center = cpu.pixel_at(80, 60);
    let bg = cpu.pixel_at(4, 4);
    assert_ne!(center, bg, "expected rendered image inside target rect");
}

#[test]
fn dashed_polyline_keyboard_editor_double_click_and_pointer_transparent() {
    use std::{cell::Cell, rc::Rc};

    use ui_core::{
        event::{InputKind, KeyCode, KeyState, Modifiers, ScrollDelta, ScrollPhase},
        interaction::{EventPhase, Propagation, RoutedEvent},
        text::{TextContent, TextEditor},
        tree::FocusPolicy,
    };

    let mut app = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = app
        .create_window(
            "interact",
            LogicalSize::new(px(300.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let clicked_counts = Rc::new(Cell::new(0u8));
    let scroll_seen = Rc::new(Cell::new(false));
    let (btn_node, editor_node) = {
        let w = app.window_mut(win).expect("w");
        let root = w.tree.root();
        let chart_node = w
            .tree
            .create_node(
                root,
                NodeKind::Chart(ui_core::tree::ChartNodeId(1)),
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .size(px(300.0), px(60.0)),
                ),
                VisualStyle::default_arc(),
            )
            .expect("chart");
        let mut chart = ChartContent::default();
        chart.layers.push(ChartLayer::Polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(10.0), px(30.0)),
                    LogicalPoint::new(px(290.0), px(30.0)),
                ],
                px(2.0),
                Color::hex(0x38BDF8),
            )
            .with_dash(6.0, 4.0),
        ));
        w.charts.set(chart_node, chart);

        let btn = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(10.0), px(70.0))
                        .size(px(120.0), px(40.0)),
                ),
                Arc::new(VisualStyle::default().with_background(Color::hex(0x223344))),
            )
            .expect("btn");
        let cc = Rc::clone(&clicked_counts);
        let ss = Rc::clone(&scroll_seen);
        w.interaction
            .on_event(btn, EventPhase::Target, move |ev, _| match &ev.event {
                RoutedEvent::Click { click_count, .. } => {
                    cc.set(*click_count);
                    Propagation::Stop
                }
                RoutedEvent::Scroll { modifiers, .. } => {
                    if modifiers.contains(Modifiers::CTRL) {
                        ss.set(true);
                        Propagation::Stop
                    } else {
                        Propagation::Continue
                    }
                }
                _ => Propagation::Continue,
            });

        let overlay = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(10.0), px(70.0))
                        .size(px(120.0), px(40.0)),
                ),
                VisualStyle::default_arc(),
            )
            .expect("overlay");
        w.tree.rare_mut(overlay).expect("rare").pointer_transparent = true;

        let ed = w
            .tree
            .create_node(
                root,
                NodeKind::Text(ui_core::tree::TextNodeId(1)),
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(10.0), px(120.0))
                        .size(px(200.0), px(30.0)),
                ),
                VisualStyle::default_arc(),
            )
            .expect("ed");
        w.tree.rare_mut(ed).expect("rare").focus_policy = FocusPolicy::TabStop;
        w.editors.insert(ed, TextEditor::new(false));
        w.texts.set(ed, TextContent::default());
        (btn, ed)
    };

    app.step_window(win, 16.0).expect("step");
    let img = app.readback(win).expect("readback");
    let mut lit = 0usize;
    let mut gap = 0usize;
    for x in 12..280 {
        let p = img.pixel_at(x, 30);
        if p[2] > 100 {
            lit += 1;
        } else {
            gap += 1;
        }
    }
    assert!(
        lit > 40 && gap > 40,
        "expected dashed polyline, lit={lit} gap={gap}"
    );

    app.click(win, 50.0, 90.0);
    app.step_window(win, 100.0).expect("step2");
    assert_eq!(clicked_counts.get(), 1);
    app.click(win, 50.0, 90.0);
    app.step_window(win, 16.0).expect("step3");
    assert_eq!(clicked_counts.get(), 2);

    app.inject_input(
        win,
        InputKind::Scroll {
            position: LogicalPoint::new(px(50.0), px(90.0)),
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(12.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::CTRL,
        },
    );
    assert!(scroll_seen.get());

    app.click(win, 40.0, 135.0);
    assert_eq!(
        app.window(win).expect("w").interaction.focus.focused(),
        Some(editor_node)
    );
    for (code, ch) in [
        (KeyCode::KeyB, "B"),
        (KeyCode::KeyT, "T"),
        (KeyCode::KeyC, "C"),
    ] {
        app.inject_input(
            win,
            InputKind::Key {
                code,
                state: KeyState::Down,
                modifiers: Modifiers::empty(),
                repeat: false,
                text: Some(ch.into()),
            },
        );
    }
    app.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::Backspace,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
    );
    let _ = btn_node;
    let text = app
        .window(win)
        .expect("w")
        .editors
        .get(&editor_node)
        .expect("editor")
        .text();
    assert_eq!(text, "BT");
}

fn render_layered_opacity_sequence(backend: HeadlessBackend) -> (RgbaImage, RgbaImage) {
    let mut app = HeadlessApp::new(backend);
    let win = app
        .create_window(
            "layer_pool",
            LogicalSize::new(px(160.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let layer_node = {
        let w = app.window_mut(win).expect("w");
        w.clear_color = Color::hex(0x0B0E14);
        let root = w.tree.root();
        let layer = w
            .tree
            .create_node(
                root,
                NodeKind::Box,
                Arc::new(
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(20.0), px(20.0))
                        .size(px(120.0), px(80.0)),
                ),
                Arc::new(VisualStyle::default().with_opacity(0.45)),
            )
            .expect("layer");
        let _child = w
            .tree
            .create_node(
                layer,
                NodeKind::Box,
                Arc::new(LayoutStyle::default().fill()),
                Arc::new(
                    VisualStyle::default()
                        .with_background(Color::hex(0x34E0A1))
                        .with_radius(px(6.0)),
                ),
            )
            .expect("child");
        layer
    };
    app.step_window(win, 16.0).expect("step1");
    let img1 = app.readback(win).expect("readback1");
    {
        let w = app.window_mut(win).expect("w");
        w.resize(LogicalSize::new(px(200.0), px(140.0)), ScaleFactor::ONE);
        w.tree
            .set_visual_style(
                layer_node,
                Arc::new(VisualStyle::default().with_opacity(0.75)),
            )
            .expect("set visual style");
        w.mark_scene_dirty();
    }
    app.step_window(win, 16.0).expect("step2");
    let img2 = app.readback(win).expect("readback2");
    (img1, img2)
}

#[test]
fn offscreen_layer_pool_opacity_and_resize_parity() {
    let (cpu1, cpu2) = render_layered_opacity_sequence(HeadlessBackend::CpuReference);
    let (gpu1, gpu2) = render_layered_opacity_sequence(HeadlessBackend::WgpuAuto);
    let diff1 = cpu1.diff(&gpu1, 6).expect("diff1");
    let diff2 = cpu2.diff(&gpu2, 6).expect("diff2");
    assert!(
        diff1.differing_ratio() < 0.02,
        "frame 1 CPU vs WGPU layer parity failed: {:?}",
        diff1
    );
    assert!(
        diff2.differing_ratio() < 0.02,
        "frame 2 (resized) CPU vs WGPU layer parity failed: {:?}",
        diff2
    );
    let p1 = gpu1.pixel_at(80, 60);
    let p2 = gpu2.pixel_at(80, 60);
    assert!(
        p2[1] > p1[1],
        "higher layer opacity should produce brighter green channel: {:?} vs {:?}",
        p1,
        p2
    );
}

#[test]
fn physical_pixel_layout_hairline_sharpness_and_chart_wicks_across_dprs() {
    for dpr in [1.0f32, 1.25, 1.5, 2.0] {
        let expected_hairline = (1.0 * dpr).floor().max(1.0) as i32;
        let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
        let win = app
            .create_window(
                "multi-dpi",
                LogicalSize::new(px(260.0), px(180.0)),
                ScaleFactor::new(dpr),
            )
            .expect("window");

        let (box_node, left_node, div_node, right_node, pill_node, dot_node, chart_node) = {
            let w = app.window_mut(win).expect("window");
            w.clear_color = Color::hex(0x101014);
            let root = w.tree.root();
            let _ = w.tree.set_layout_style(
                root,
                Arc::new(
                    LayoutStyle::default()
                        .column()
                        .fill()
                        .padding(ui_core::math::LogicalEdges::all(px(11.0)))
                        .gap(px(0.0), px(7.0)),
                ),
            );
            let box_node = w
                .tree
                .create_node(
                    root,
                    NodeKind::Box,
                    Arc::new(
                        LayoutStyle::default()
                            .row()
                            .width_percent(1.0)
                            .height(px(40.0)),
                    ),
                    Arc::new(
                        VisualStyle::default()
                            .with_background(Color::hex(0x202026))
                            .with_border(px(1.0), Color::rgb8(255, 255, 255)),
                    ),
                )
                .expect("box");
            let left_node = w
                .tree
                .create_node(
                    box_node,
                    NodeKind::Box,
                    Arc::new(LayoutStyle::default().flex_grow(1.0).height_percent(1.0)),
                    VisualStyle::default_arc(),
                )
                .expect("left");
            let div_node = w
                .tree
                .create_node(
                    box_node,
                    NodeKind::Box,
                    Arc::new(LayoutStyle::default().width(px(1.0)).height_percent(1.0)),
                    Arc::new(VisualStyle::default().with_background(Color::rgb8(255, 255, 255))),
                )
                .expect("div");
            let right_node = w
                .tree
                .create_node(
                    box_node,
                    NodeKind::Box,
                    Arc::new(LayoutStyle::default().flex_grow(1.0).height_percent(1.0)),
                    VisualStyle::default_arc(),
                )
                .expect("right");

            let pill_node = w
                .tree
                .create_node(
                    root,
                    NodeKind::Box,
                    Arc::new(
                        LayoutStyle::default()
                            .row()
                            .size(px(30.0), px(16.0))
                            .align_center()
                            .justify_center(),
                    ),
                    Arc::new(
                        VisualStyle::default()
                            .with_background(Color::hex(0x282830))
                            .with_radius(px(999.0)),
                    ),
                )
                .expect("pill");
            let dot_node = w
                .tree
                .create_node(
                    pill_node,
                    NodeKind::Box,
                    Arc::new(LayoutStyle::default().size(px(12.0), px(12.0))),
                    Arc::new(
                        VisualStyle::default()
                            .with_background(Color::rgb8(240, 240, 240))
                            .with_radius(px(999.0)),
                    ),
                )
                .expect("dot");

            let chart_node = w
                .tree
                .create_node(
                    root,
                    NodeKind::Chart(ChartNodeId(7)),
                    Arc::new(LayoutStyle::default().width_percent(1.0).height(px(80.0))),
                    VisualStyle::default_arc(),
                )
                .expect("chart");
            let mut content = ChartContent::default();
            content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(10.0), px(40.0)),
                    LogicalPoint::new(px(210.0), px(40.0)),
                ],
                px(1.0),
                Color::rgb8(255, 255, 255),
            )));
            let mut bars = Vec::with_capacity(5);
            for i in 0..5 {
                let x = 25.0 + i as f32 * 37.3;
                bars.push(BarInstance::candle(
                    x,
                    7.0,
                    22.0,
                    56.0,
                    8.0,
                    72.0,
                    Color::rgb8(60, 220, 140),
                ));
            }
            content.layers.push(ChartLayer::Bars(bars));
            w.charts.set(chart_node, content);
            (
                box_node, left_node, div_node, right_node, pill_node, dot_node, chart_node,
            )
        };

        app.step_window(win, 16.0).expect("step");
        let img = app.readback(win).expect("readback");
        let w = app.window(win).expect("window");

        let g_box = w.tree.geometry(box_node).expect("g_box");
        let g_left = w.tree.geometry(left_node).expect("g_left");
        let g_div = w.tree.geometry(div_node).expect("g_div");
        let g_right = w.tree.geometry(right_node).expect("g_right");
        assert_eq!(
            g_div.device_rect.width().0,
            expected_hairline,
            "dpr={dpr}: divider width mismatch"
        );
        assert_eq!(g_left.device_rect.x1.0, g_div.device_rect.x0.0);
        assert_eq!(g_div.device_rect.x1.0, g_right.device_rect.x0.0);

        let sample_x = ((g_left.device_rect.x0.0 + g_left.device_rect.x1.0) / 2) as u32;
        let top_y = g_box.device_rect.y0.0 as u32;
        let mut lit_border_rows = 0i32;
        for y in top_y.saturating_sub(2)..=(top_y + 3) {
            if img.pixel_at(sample_x, y)[0] > 200 {
                lit_border_rows += 1;
            }
        }
        assert_eq!(
            lit_border_rows, expected_hairline,
            "dpr={dpr}: 1px top border must span exact {expected_hairline} physical rows, got {lit_border_rows}"
        );

        let g_pill = w.tree.geometry(pill_node).expect("g_pill");
        let g_dot = w.tree.geometry(dot_node).expect("g_dot");
        let pill_cy =
            g_pill.physical_rect.origin.y.value() + g_pill.physical_rect.size.height.value() * 0.5;
        let dot_cy =
            g_dot.physical_rect.origin.y.value() + g_dot.physical_rect.size.height.value() * 0.5;
        assert!(
            (pill_cy - dot_cy).abs() < 0.01,
            "dpr={dpr}: centered circle center {dot_cy} must match pill center {pill_cy}"
        );

        let g_chart = w.tree.geometry(chart_node).expect("g_chart");
        let grid_x = (g_chart.device_rect.x0.0 + (15.0 * dpr) as i32) as u32;
        let grid_y_approx = (g_chart.device_rect.y0.0 + (40.0 * dpr).round() as i32) as u32;
        let mut lit_grid_rows = 0i32;
        for y in grid_y_approx.saturating_sub(3)..=(grid_y_approx + 3) {
            if img.pixel_at(grid_x, y)[0] > 200 {
                lit_grid_rows += 1;
            }
        }
        assert_eq!(
            lit_grid_rows, expected_hairline,
            "dpr={dpr}: chart horizontal 1px gridline must span exact {expected_hairline} rows, got {lit_grid_rows}"
        );

        let wick_y = (g_chart.device_rect.y0.0 + (14.0 * dpr).round() as i32) as u32;
        for i in 0..5 {
            let cx =
                (g_chart.device_rect.x0.0 as f32 + (25.0 + i as f32 * 37.3) * dpr).round() as u32;
            let mut lit_wick_cols = 0i32;
            for x in cx.saturating_sub(3)..=(cx + 3) {
                if img.pixel_at(x, wick_y)[1] > 180 {
                    lit_wick_cols += 1;
                }
            }
            assert_eq!(
                lit_wick_cols, expected_hairline,
                "dpr={dpr} bar={i}: 1px candle wick must span exact {expected_hairline} cols, got {lit_wick_cols}"
            );
        }
    }
}

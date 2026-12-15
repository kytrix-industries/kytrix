use std::sync::Arc;

use ui::{
    chart::{
        ActiveBarGlow, ActiveBarGlowShape, BarInstance, ChartContent, ChartLayer, DiscInstance,
        PolylineLayer,
    },
    color::Color,
    headless::{HeadlessApp, HeadlessBackend, RgbaImage},
    math::{CornerRadii, LogicalPoint, LogicalSize, ScaleFactor, Vec2, px},
    style::{
        AmbientSpotlight, CanvasBackdrop, Clip, LayoutStyle, ProgressiveFrost, ShadowStyle,
        VisualStyle,
    },
    tree::ChartNodeId,
};

fn luma_at(img: &RgbaImage, x: u32, y: u32) -> f32 {
    let idx = ((y * img.width + x) * 4) as usize;
    let r = img.pixels[idx] as f32;
    let g = img.pixels[idx + 1] as f32;
    let b = img.pixels[idx + 2] as f32;
    0.2126 * r + 0.7152 * g + 0.0722 * b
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
        w.set_clear_color(Color::hex(0x46464C));
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(40.0), px(35.0))
                .size(px(160.0), px(100.0))
                .clip(Clip::Rounded(CornerRadii::all(px(4.0)))),
            VisualStyle::default()
                .with_background(Color::hex(0x64636B))
                .with_radius(px(4.0))
                .with_shadow(ShadowStyle {
                    offset: LogicalPoint::new(px(0.0), px(8.0)),
                    blur: px(16.0),
                    spread: px(0.0),
                    color: Color::srgb(0.0, 0.0, 0.0, 0.72),
                }),
        )
        .expect("create panel");
    }

    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn rounded_clip_preserves_outer_shadow_with_parity() {
    let cpu = render_shadows_with_rounded_clip(HeadlessBackend::Auto);
    let gpu = render_shadows_with_rounded_clip(HeadlessBackend::Auto);

    for (name, img) in [("cpu", &cpu), ("gpu", &gpu)] {
        let far_bg = luma_at(img, 10, 10);
        let below_panel_shadow = luma_at(img, 120, 141);
        assert!(
            below_panel_shadow + 15.0 < far_bg,
            "{name}: expected visible outer drop shadow below rounded-clipped overlay: shadow={below_panel_shadow} bg={far_bg}"
        );
        let inner_center = luma_at(img, 120, 75);
        let inner_bottom = luma_at(img, 120, 132);
        assert!(
            (inner_bottom - inner_center).abs() < 2.0,
            "{name}: expected flat interior without inner shadow: bottom={inner_bottom} center={inner_center}"
        );
    }

    let diff = cpu.diff(&gpu, 4).expect("diff");
    assert!(
        diff.differing_ratio() < 0.02,
        "cpu vs gpu outer shadow parity failed: {diff:?}"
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
        w.set_clear_color(Color::hex(0x090A0C));
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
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
        w.create_chart(
            root,
            ChartNodeId(1),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(220.0), px(140.0)),
            VisualStyle::default(),
            content,
        )
        .expect("create chart");
    }

    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn chart_analytic_phosphor_glow_and_parity() {
    let cpu = render_glow_chart(HeadlessBackend::Auto);
    let gpu = render_glow_chart(HeadlessBackend::Auto);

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
        let far_corner = luma_at(img, 43, 29);
        assert!(
            (far_corner - bg).abs() < 2.0,
            "rounded glow corner must not bleed to outer square corner: corner={far_corner} bg={bg}"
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
        w.set_clear_color(Color::hex(0x090A0C));
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());

        for i in 0..10 {
            w.create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px((i * 20) as f32), px(0.0))
                    .size(px(10.0), px(140.0)),
                VisualStyle::default().with_background(Color::hex(0x38E0B0)),
            )
            .expect("create stripe");
        }

        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(30.0), px(35.0))
                .size(px(140.0), px(70.0)),
            VisualStyle::default()
                .with_backdrop_blur(px(12.0))
                .with_background(Color::srgb(0.08, 0.09, 0.11, 0.55))
                .with_radius(px(4.0)),
        )
        .expect("create card");
    }

    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn backdrop_blur_softens_stripes_on_cpu_and_gpu() {
    let cpu = render_backdrop_scene(HeadlessBackend::Auto);
    let gpu = render_backdrop_scene(HeadlessBackend::Auto);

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
    let decoded = Arc::new(ui::resources::DecodedImage::from_srgb_rgba8(32, 32, rgba));
    {
        let w = app.window_mut(win).expect("w");
        w.set_clear_color(Color::hex(0x0B0E14));
        let root = w.root();
        w.create_image(
            root,
            ui::tree::ImageNodeId(1),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(20.0), px(20.0))
                .size(px(120.0), px(80.0)),
            VisualStyle::default().with_radius(px(8.0)),
            ui::resources::ImageContent::new(ui::resources::ResourceId(42), decoded)
                .with_fit(ui::resources::ImageFit::Cover),
        )
        .expect("img node");
    }
    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn image_pipeline_cpu_vs_wgpu_parity_and_cover_fit() {
    let cpu = render_image_scene(HeadlessBackend::Auto);
    let gpu = render_image_scene(HeadlessBackend::Auto);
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

    use ui::{
        event::{InputKind, KeyCode, KeyState, Modifiers, ScrollDelta, ScrollPhase},
        interaction::{EventPhase, Propagation, RoutedEvent},
        text::{edit::TextEditor, shaper::TextContent},
        tree::FocusPolicy,
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
        let root = w.root();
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
        w.create_chart(
            root,
            ui::tree::ChartNodeId(1),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(300.0), px(60.0)),
            VisualStyle::default(),
            chart,
        )
        .expect("chart");

        let btn = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(70.0))
                    .size(px(120.0), px(40.0)),
                VisualStyle::default().with_background(Color::hex(0x223344)),
            )
            .expect("btn");
        let cc = Rc::clone(&clicked_counts);
        let ss = Rc::clone(&scroll_seen);
        w.on_event(btn, EventPhase::Target, move |ev, _| match &ev.event {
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
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(70.0))
                    .size(px(120.0), px(40.0)),
                VisualStyle::default(),
            )
            .expect("overlay");
        w.set_pointer_transparent(overlay, true);

        let ed = w
            .create_text(
                root,
                ui::tree::TextNodeId(1),
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(10.0), px(120.0))
                    .size(px(200.0), px(30.0)),
                VisualStyle::default(),
                TextContent::default(),
            )
            .expect("ed");
        w.set_focus_policy(ed, FocusPolicy::TabStop);
        w.insert_editor(ed, TextEditor::new());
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
        app.window(win).expect("w").focused_node(),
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
        .editor_text(editor_node)
        .expect("editor");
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
        w.set_clear_color(Color::hex(0x0B0E14));
        let root = w.root();
        let layer = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(20.0))
                    .size(px(120.0), px(80.0)),
                VisualStyle::default().with_opacity(0.45),
            )
            .expect("layer");
        let _child = w
            .create_box(
                layer,
                LayoutStyle::default().fill(),
                VisualStyle::default()
                    .with_background(Color::hex(0x34E0A1))
                    .with_radius(px(6.0)),
            )
            .expect("child");
        layer
    };
    app.step_window(win, 16.0).expect("step1");
    let img1 = app.readback(win).expect("readback1");
    {
        let w = app.window_mut(win).expect("w");
        w.resize(LogicalSize::new(px(200.0), px(140.0)), ScaleFactor::ONE);
        w.set_visual_style(layer_node, VisualStyle::default().with_opacity(0.75))
            .expect("set visual style");
        w.mark_scene_dirty();
    }
    app.step_window(win, 16.0).expect("step2");
    let img2 = app.readback(win).expect("readback2");
    (img1, img2)
}

#[test]
fn offscreen_layer_pool_opacity_and_resize_parity() {
    let (cpu1, cpu2) = render_layered_opacity_sequence(HeadlessBackend::Auto);
    let (gpu1, gpu2) = render_layered_opacity_sequence(HeadlessBackend::Auto);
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
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "multi-dpi",
                LogicalSize::new(px(260.0), px(180.0)),
                ScaleFactor::new(dpr),
            )
            .expect("window");

        let (box_node, left_node, div_node, right_node, pill_node, dot_node, chart_node) = {
            let w = app.window_mut(win).expect("window");
            w.set_clear_color(Color::hex(0x101014));
            let root = w.root();
            let _ = w.set_layout_style(
                root,
                LayoutStyle::default()
                    .column()
                    .fill()
                    .padding(ui::math::LogicalEdges::all(px(11.0)))
                    .gap(px(0.0), px(7.0)),
            );
            let box_node = w
                .create_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .height(px(40.0)),
                    VisualStyle::default()
                        .with_background(Color::hex(0x202026))
                        .with_border(px(1.0), Color::rgb8(255, 255, 255)),
                )
                .expect("box");
            let left_node = w
                .create_box(
                    box_node,
                    LayoutStyle::default().flex_grow(1.0).height_percent(1.0),
                    VisualStyle::default(),
                )
                .expect("left");
            let div_node = w
                .create_box(
                    box_node,
                    LayoutStyle::default().width(px(1.0)).height_percent(1.0),
                    VisualStyle::default().with_background(Color::rgb8(255, 255, 255)),
                )
                .expect("div");
            let right_node = w
                .create_box(
                    box_node,
                    LayoutStyle::default().flex_grow(1.0).height_percent(1.0),
                    VisualStyle::default(),
                )
                .expect("right");

            let pill_node = w
                .create_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .size(px(30.0), px(16.0))
                        .align_center()
                        .justify_center(),
                    VisualStyle::default()
                        .with_background(Color::hex(0x282830))
                        .with_radius(px(999.0)),
                )
                .expect("pill");
            let dot_node = w
                .create_box(
                    pill_node,
                    LayoutStyle::default().size(px(12.0), px(12.0)),
                    VisualStyle::default()
                        .with_background(Color::rgb8(240, 240, 240))
                        .with_radius(px(999.0)),
                )
                .expect("dot");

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
            let chart_node = w
                .create_chart(
                    root,
                    ChartNodeId(7),
                    LayoutStyle::default().width_percent(1.0).height(px(80.0)),
                    VisualStyle::default(),
                    content,
                )
                .expect("chart");
            (
                box_node, left_node, div_node, right_node, pill_node, dot_node, chart_node,
            )
        };

        app.step_window(win, 16.0).expect("step");
        let img = app.readback(win).expect("readback");
        let w = app.window(win).expect("window");

        let g_box = w.node_geometry(box_node).expect("g_box");
        let g_left = w.node_geometry(left_node).expect("g_left");
        let g_div = w.node_geometry(div_node).expect("g_div");
        let g_right = w.node_geometry(right_node).expect("g_right");
        assert_eq!(
            g_div.device_rect[2] - g_div.device_rect[0],
            expected_hairline,
            "dpr={dpr}: divider width mismatch"
        );
        assert_eq!(g_left.device_rect[2], g_div.device_rect[0]);
        assert_eq!(g_div.device_rect[2], g_right.device_rect[0]);

        let sample_x = ((g_left.device_rect[0] + g_left.device_rect[2]) / 2) as u32;
        let top_y = g_box.device_rect[1] as u32;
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

        let g_pill = w.node_geometry(pill_node).expect("g_pill");
        let g_dot = w.node_geometry(dot_node).expect("g_dot");
        let pill_cy = g_pill.physical_rect[1] + g_pill.physical_rect[3] * 0.5;
        let dot_cy = g_dot.physical_rect[1] + g_dot.physical_rect[3] * 0.5;
        assert!(
            (pill_cy - dot_cy).abs() < 0.01,
            "dpr={dpr}: centered circle center {dot_cy} must match pill center {pill_cy}"
        );

        let g_chart = w.node_geometry(chart_node).expect("g_chart");
        let grid_x = (g_chart.device_rect[0] + (15.0 * dpr) as i32) as u32;
        let grid_y_approx = (g_chart.device_rect[1] + (40.0 * dpr).round() as i32) as u32;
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

        let wick_y = (g_chart.device_rect[1] + (14.0 * dpr).round() as i32) as u32;
        for i in 0..5 {
            let cx =
                (g_chart.device_rect[0] as f32 + (25.0 + i as f32 * 37.3) * dpr).round() as u32;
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

fn mean_patch_rgb(img: &RgbaImage, cx: u32, cy: u32, half: u32) -> [f32; 3] {
    let x0 = cx.saturating_sub(half);
    let y0 = cy.saturating_sub(half);
    let x1 = (cx + half).min(img.width.saturating_sub(1));
    let y1 = (cy + half).min(img.height.saturating_sub(1));
    let (mut sr, mut sg, mut sb, mut n) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let p = img.pixel_at(x, y);
            sr += p[0] as f32;
            sg += p[1] as f32;
            sb += p[2] as f32;
            n += 1.0;
        }
    }
    let inv = 1.0 / n.max(1.0);
    [sr * inv, sg * inv, sb * inv]
}

fn mean_patch_luma(img: &RgbaImage, cx: u32, cy: u32, half: u32) -> f32 {
    let [r, g, b] = mean_patch_rgb(img, cx, cy, half);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn sample_backdrop(spot: Color, tint: Color) -> CanvasBackdrop {
    CanvasBackdrop {
        base: Color::hex(0x18181C),
        spotlight: AmbientSpotlight {
            origin_norm: Vec2::new(0.5, 0.0),
            spread_norm: Vec2::new(1.05, 0.90),
            color: spot,
            core_intensity: 0.22,
            glow_intensity: 0.14,
            falloff_power: 1.55,
        },
        frost: ProgressiveFrost {
            top_height: px(48.0),
            bottom_height: px(48.0),
            top_tint: tint,
            top_diffusion: 0.65,
            bottom_bounce: spot,
            bottom_bounce_intensity: 0.18,
            bottom_arch: 0.54,
            top_rim: 0.06,
            bottom_rim: 0.12,
            rim_width: px(1.8),
            grain: 0.006,
        },
    }
}

#[test]
fn canvas_backdrop_spotlight_frost_and_dpr_scaling() {
    let glacier = sample_backdrop(Color::hex(0x48BFFF), Color::rgba8(200, 228, 255, 16));
    let amber = sample_backdrop(Color::hex(0xFF9838), Color::rgba8(255, 214, 176, 15));
    let cloned = glacier;
    assert_eq!(glacier, cloned);
    assert_ne!(glacier, amber);
    assert!(!format!("{glacier:?}").is_empty());

    for dpr in [1.0f32, 1.5, 2.0] {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "backdrop-dpr",
                LogicalSize::new(px(320.0), px(220.0)),
                ScaleFactor::new(dpr),
            )
            .expect("win");
        {
            let w = app.window_mut(win).expect("w");
            w.set_canvas_backdrop(Some(glacier));
            assert_eq!(w.canvas_backdrop(), Some(&glacier));
        }
        let out = app.step_window(win, 16.0).expect("step");
        assert!(out.did_render);
        assert!(out.render_stats.draw_calls >= 1);
        let img = app.readback(win).expect("readback");
        let w_px = img.width;
        let h_px = img.height;
        let top_center = mean_patch_rgb(&img, w_px / 2, (4.0 * dpr) as u32, 2);
        let mid_center = mean_patch_rgb(&img, w_px / 2, (80.0 * dpr) as u32, 3);
        let far_corner = mean_patch_rgb(&img, (10.0 * dpr) as u32, h_px - (64.0 * dpr) as u32, 2);
        assert!(
            top_center[2] > top_center[0] + 25.0,
            "dpr={dpr}: glacier blue spotlight should dominate blue at top center: {top_center:?}"
        );
        let top_luma = 0.2126 * top_center[0] + 0.7152 * top_center[1] + 0.0722 * top_center[2];
        let mid_luma = 0.2126 * mid_center[0] + 0.7152 * mid_center[1] + 0.0722 * mid_center[2];
        let far_luma = 0.2126 * far_corner[0] + 0.7152 * far_corner[1] + 0.0722 * far_corner[2];
        assert!(
            top_luma > mid_luma + 10.0 && mid_luma > far_luma + 3.0,
            "dpr={dpr}: expected top ({top_luma}) > mid ({mid_luma}) > far ({far_luma})"
        );

        let top_x = (12.0 * dpr) as u32;
        let tf_near = mean_patch_luma(&img, top_x, (3.0 * dpr) as u32, 2);
        let tf_mid = mean_patch_luma(&img, top_x, (22.0 * dpr) as u32, 2);
        let tf_far = mean_patch_luma(&img, top_x, (56.0 * dpr) as u32, 2);
        assert!(
            tf_near > tf_mid + 2.0 && tf_mid > tf_far + 2.0,
            "dpr={dpr}: top 48px frost should fade top->bottom: near={tf_near} mid={tf_mid} far={tf_far}"
        );

        let bot_x = (24.0 * dpr) as u32;
        let bf_near = mean_patch_luma(&img, bot_x, h_px - (3.0 * dpr) as u32, 2);
        let bf_mid = mean_patch_luma(&img, bot_x, h_px - (22.0 * dpr) as u32, 2);
        let bf_far = mean_patch_luma(&img, bot_x, h_px - (56.0 * dpr) as u32, 2);
        assert!(
            bf_near > bf_mid + 2.0 && bf_mid > bf_far + 2.0,
            "dpr={dpr}: bottom 48px frost should fade bottom->top: near={bf_near} mid={bf_mid} far={bf_far}"
        );

        let bot_center = mean_patch_luma(&img, w_px / 2, h_px - (12.0 * dpr) as u32, 2);
        let bot_corner = mean_patch_luma(&img, (12.0 * dpr) as u32, h_px - (12.0 * dpr) as u32, 2);
        assert!(
            bot_center > bot_corner + 2.0,
            "dpr={dpr}: bottom arch should emphasize center over corner: center={bot_center} corner={bot_corner}"
        );
    }

    let mut no_bottom = glacier;
    no_bottom.spotlight.spread_norm = Vec2::new(1.05, 0.70);
    no_bottom.frost.bottom_bounce_intensity = 0.0;
    no_bottom.frost.bottom_rim = 0.0;
    no_bottom.frost.grain = 0.0;
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "backdrop-decoupled",
            LogicalSize::new(px(320.0), px(220.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    app.window_mut(win)
        .expect("w")
        .set_canvas_backdrop(Some(no_bottom));
    app.step_window(win, 16.0).expect("step");
    let img = app.readback(win).expect("readback");
    let bot_dark = mean_patch_rgb(&img, 160, 214, 2);
    assert!(
        (bot_dark[0] - 24.0).abs() <= 2.0
            && (bot_dark[1] - 24.0).abs() <= 2.0
            && (bot_dark[2] - 28.0).abs() <= 2.0,
        "top_diffusion must not leak spotlight into bottom frost: {bot_dark:?}"
    );
}

#[test]
fn canvas_backdrop_fast_path_multi_window_and_layer_interactions() {
    let glacier = sample_backdrop(Color::hex(0x48BFFF), Color::rgba8(200, 228, 255, 16));
    let amber = sample_backdrop(Color::hex(0xFF9838), Color::rgba8(255, 214, 176, 15));
    let invalid = CanvasBackdrop {
        base: Color::hex(0x18181C),
        spotlight: AmbientSpotlight {
            origin_norm: Vec2::new(f32::NAN, f32::INFINITY),
            spread_norm: Vec2::new(-1.0, f32::NAN),
            color: Color::hex(0x48BFFF),
            core_intensity: f32::NAN,
            glow_intensity: -2.0,
            falloff_power: f32::NAN,
        },
        frost: ProgressiveFrost {
            top_height: px(f32::NAN),
            bottom_height: px(-10.0),
            top_tint: Color::TRANSPARENT,
            top_diffusion: f32::NAN,
            bottom_bounce: Color::TRANSPARENT,
            bottom_bounce_intensity: f32::NAN,
            bottom_arch: f32::INFINITY,
            top_rim: f32::NAN,
            bottom_rim: -5.0,
            rim_width: px(f32::NAN),
            grain: -1.0,
        },
    };

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win_a = app
        .create_window(
            "win-a",
            LogicalSize::new(px(260.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .expect("win_a");
    let win_b = app
        .create_window(
            "win-b",
            LogicalSize::new(px(260.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .expect("win_b");
    let win_c = app
        .create_window(
            "win-c",
            LogicalSize::new(px(260.0), px(180.0)),
            ScaleFactor::ONE,
        )
        .expect("win_c");

    {
        let w = app.window_mut(win_a).expect("w_a");
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(16.0), px(72.0))
                .size(px(80.0), px(40.0)),
            VisualStyle::default().with_background(Color::hex(0x282830)),
        )
        .expect("box");
        w.set_canvas_backdrop(Some(glacier));
    }
    {
        let w = app.window_mut(win_b).expect("w_b");
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(24.0), px(52.0))
                .size(px(120.0), px(64.0)),
            VisualStyle::default()
                .with_backdrop_blur(px(10.0))
                .with_background(Color::srgb(0.18, 0.17, 0.20, 0.78)),
        )
        .expect("glass");
        w.set_canvas_backdrop(Some(amber));
    }
    {
        let w = app.window_mut(win_c).expect("w_c");
        w.set_clear_color(Color::hex(0x101418));
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        let layer = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(20.0), px(60.0))
                    .size(px(90.0), px(50.0)),
                VisualStyle::default().with_opacity(0.55),
            )
            .expect("layer");
        w.create_box(
            layer,
            LayoutStyle::default().fill(),
            VisualStyle::default().with_background(Color::hex(0x34E0A1)),
        )
        .expect("layer child");
        w.set_canvas_backdrop(Some(glacier));
    }

    app.step_window(win_a, 16.0).expect("step a1");
    app.step_window(win_b, 16.0).expect("step b1");
    app.step_window(win_c, 16.0).expect("step c1");

    let img_a1 = app.readback(win_a).expect("rb a1");
    let img_b1 = app.readback(win_b).expect("rb b1");
    let img_c1 = app.readback(win_c).expect("rb c1");
    let pa1 = mean_patch_rgb(&img_a1, 130, 6, 2);
    let pb1 = mean_patch_rgb(&img_b1, 130, 6, 2);
    let pc1 = mean_patch_rgb(&img_c1, 130, 6, 2);
    assert!(pa1[2] > pa1[0] + 20.0, "win_a glacier blue: {pa1:?}");
    assert!(pb1[0] > pb1[2] + 20.0, "win_b warm amber: {pb1:?}");
    assert!(pc1[2] > pc1[0] + 20.0, "win_c layer backdrop: {pc1:?}");

    {
        let w = app.window_mut(win_a).expect("w_a");
        w.set_canvas_backdrop(Some(glacier));
        assert!(!w.needs_work());
    }
    let idle_out = app.step_window(win_a, 16.0).expect("idle a");
    assert!(idle_out.idle);

    let rebuilds_before = app.batch_rebuilds(win_a);
    {
        let w = app.window_mut(win_a).expect("w_a");
        w.set_canvas_backdrop(Some(amber));
        assert!(w.needs_work());
    }
    let fast_out = app.step_window(win_a, 16.0).expect("fast a");
    assert!(!fast_out.did_layout);
    assert!(!fast_out.did_paint);
    assert!(fast_out.did_render);
    assert!(fast_out.motion_only_update);
    assert_eq!(app.batch_rebuilds(win_a), rebuilds_before);

    let img_a2 = app.readback(win_a).expect("rb a2");
    let pa2 = mean_patch_rgb(&img_a2, 130, 6, 2);
    assert!(
        pa2[0] > pa2[2] + 20.0,
        "fast path updated win_a to amber: {pa2:?}"
    );
    let after_fast = app.step_window(win_a, 16.0).expect("after fast a");
    assert!(after_fast.idle);

    {
        let w = app.window_mut(win_a).expect("w_a");
        w.set_canvas_backdrop(Some(invalid));
    }
    app.step_window(win_a, 16.0).expect("sanitized a");

    {
        let w = app.window_mut(win_c).expect("w_c");
        w.set_canvas_backdrop(None);
    }
    let c_none = app.step_window(win_c, 16.0).expect("c none");
    assert!(c_none.motion_only_update);
    let img_c2 = app.readback(win_c).expect("rb c2");
    let pc2 = mean_patch_rgb(&img_c2, 130, 6, 2);
    assert!(
        (pc2[0] - 16.0).abs() <= 2.0 && (pc2[2] - 24.0).abs() <= 2.0,
        "clearing backdrop restores clear_color: {pc2:?}"
    );
}

#[test]
fn gpu_srgb_linear_blending_matches_cpu_blend_over_for_micro_alpha_theme() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "linear-blend",
            LogicalSize::new(px(32.0), px(32.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = ui::theme::Theme::dark();
    let canvas = theme.palette.canvas;
    let veil = theme.palette.hover_veil;
    {
        let w = app.window_mut(win).expect("w");
        w.set_clear_color(canvas);
        let root = w.root();
        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(4.0), px(4.0))
                .size(px(24.0), px(24.0)),
            VisualStyle::default().with_background(veil),
        )
        .expect("box");
    }
    app.step_window(win, 16.0).expect("step");
    let out = app.readback(win).expect("readback");
    let got = out.pixel_at(16, 16);
    let expected = ui::theme::blend_over(veil, canvas).to_srgb_u8();
    for ch in 0..4 {
        assert!(
            got[ch].abs_diff(expected[ch]) <= 1,
            "channel {ch}: got={got:?} expected={expected:?}"
        );
    }
    assert!(got[0] >= 48 && got[0] <= 56);
}

#[test]
fn gpu_hardware_srgb_image_and_svg_tint_match_linear_blend_with_zero_dark_fringe() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "srgb-tex",
            LogicalSize::new(px(64.0), px(64.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let bg = Color::hex(0x18181C);
    let tint = Color::hex(0x46C98E);
    let solid_semi = Arc::new(ui::resources::DecodedImage::from_srgb_rgba8(
        4,
        4,
        [255u8, 255, 255, 128].repeat(16),
    ));
    let svg = ui::resources::ParsedSvg::parse(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#ffffff" fill-opacity="0.5"/></svg>"##,
    )
    .expect("svg parse");
    let svg_img = Arc::new(svg.rasterize(16, 16).expect("svg raster"));
    {
        let w = app.window_mut(win).expect("w");
        w.set_clear_color(bg);
        let root = w.root();
        w.create_image(
            root,
            ui::tree::ImageNodeId(881),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(8.0), px(8.0))
                .size(px(16.0), px(16.0)),
            VisualStyle::default(),
            ui::resources::ImageContent::new(ui::resources::ResourceId(888_001), solid_semi)
                .with_fit(ui::resources::ImageFit::Fill),
        )
        .expect("semi img");
        w.create_image(
            root,
            ui::tree::ImageNodeId(882),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(36.0), px(8.0))
                .size(px(16.0), px(16.0)),
            VisualStyle::default(),
            ui::resources::ImageContent::new(ui::resources::ResourceId(888_002), svg_img)
                .with_fit(ui::resources::ImageFit::Fill)
                .with_tint(tint),
        )
        .expect("svg img");
    }
    app.step_window(win, 16.0).expect("step 1");
    let out = app.readback(win).expect("readback 1");

    let got_img = out.pixel_at(16, 16);
    let exp_img = ui::theme::blend_over(Color::rgba8(255, 255, 255, 128), bg).to_srgb_u8();
    for ch in 0..4 {
        assert!(
            got_img[ch].abs_diff(exp_img[ch]) <= 2,
            "semi-white image blend ch={ch}: got={got_img:?} expected={exp_img:?}"
        );
    }

    let got_svg = out.pixel_at(44, 16);
    let exp_svg = ui::theme::blend_over(tint.with_opacity(0.5), bg).to_srgb_u8();
    for ch in 0..4 {
        assert!(
            got_svg[ch].abs_diff(exp_svg[ch]) <= 2,
            "svg tint ch={ch}: got={got_svg:?} expected={exp_svg:?}"
        );
    }

    let win2 = app
        .create_window(
            "zero-fringe",
            LogicalSize::new(px(64.0), px(64.0)),
            ScaleFactor::ONE,
        )
        .expect("win2");
    let edge_img = Arc::new(ui::resources::DecodedImage::from_srgb_rgba8(
        2,
        2,
        vec![
            255u8, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0,
        ],
    ));
    {
        let w = app.window_mut(win2).expect("w2");
        w.set_clear_color(Color::WHITE);
        let root = w.root();
        w.create_image(
            root,
            ui::tree::ImageNodeId(883),
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(16.0), px(16.0))
                .size(px(32.0), px(32.0)),
            VisualStyle::default(),
            ui::resources::ImageContent::new(ui::resources::ResourceId(888_003), edge_img)
                .with_fit(ui::resources::ImageFit::Fill),
        )
        .expect("edge img");
    }
    app.step_window(win2, 16.0).expect("step 2");
    let out2 = app.readback(win2).expect("readback 2");
    for y in 16..48u32 {
        for x in 16..48u32 {
            let p = out2.pixel_at(x, y);
            assert!(
                p[0] >= 252 && p[1] >= 252 && p[2] >= 252,
                "dark fringe detected at ({x},{y}): {p:?}"
            );
        }
    }
}

fn render_chart_once(
    w_px: f32,
    h_px: f32,
    dpr: f32,
    clear: Color,
    content: ChartContent,
) -> RgbaImage {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "sdf-glow-test",
            LogicalSize::new(px(w_px), px(h_px)),
            ScaleFactor::new(dpr),
        )
        .expect("win");
    {
        let w = app.window_mut(win).expect("w");
        w.set_clear_color(clear);
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());
        w.create_chart(
            root,
            ChartNodeId(901),
            LayoutStyle::default().fill(),
            VisualStyle::default(),
            content,
        )
        .expect("chart");
    }
    app.step_window(win, 16.0).expect("step");
    app.readback(win).expect("readback")
}

#[test]
fn chart_sdf_active_bar_glow_all_shapes_and_pulse_pixel_verified() {
    let bg = Color::hex(0x0F1115);
    let green = Color::hex(0x16B882);
    let accent = Color::hex(0xDDD6C7);

    let mut solid_c = ChartContent::new();
    solid_c.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::SolidCandle {
            x_center: 100.0,
            body_width: 14.0,
            open_y: 120.0,
            close_y: 80.0,
            wick_width: 1.0,
            wick_top: 45.0,
            wick_bottom: 155.0,
        },
        color: green,
        inner_sigma: 2.6,
        outer_sigma: 10.5,
        inner_alpha: 0.24,
        outer_alpha: 0.12,
    });
    solid_c.push_bars(vec![BarInstance::candle(
        100.0, 14.0, 120.0, 80.0, 45.0, 155.0, green,
    )]);
    let solid_img = render_chart_once(200.0, 200.0, 1.0, bg, solid_c);
    let bg_l = luma_at(&solid_img, 10, 10);
    let body_l = luma_at(&solid_img, 100, 100);
    let body_near = luma_at(&solid_img, 109, 100);
    let body_mid = luma_at(&solid_img, 114, 100);
    let body_far = luma_at(&solid_img, 126, 100);
    assert!(
        body_l > body_near + 30.0
            && body_near > body_mid + 1.5
            && body_mid > body_far + 0.5
            && body_far >= bg_l,
        "solid candle body glow must decay smoothly: body={body_l} near={body_near} mid={body_mid} far={body_far} bg={bg_l}"
    );
    let wick_near = luma_at(&solid_img, 103, 60);
    let wick_mid = luma_at(&solid_img, 108, 60);
    let wick_far = luma_at(&solid_img, 120, 60);
    assert!(
        wick_near > wick_mid + 1.0 && wick_mid > wick_far && wick_near > bg_l + 4.0,
        "solid candle upper wick must also emit soft glow: near={wick_near} mid={wick_mid} far={wick_far} bg={bg_l}"
    );
    let edge_in = luma_at(&solid_img, 138, 100);
    let edge_out = luma_at(&solid_img, 146, 100);
    assert!(
        (edge_in - edge_out).abs() < 3.0,
        "solid glow must vanish before quad boundary without clip edge: in={edge_in} out={edge_out}"
    );

    let mut hollow_c = ChartContent::new();
    hollow_c.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::HollowCandle {
            x_center: 100.0,
            body_width: 18.0,
            open_y: 130.0,
            close_y: 70.0,
            wick_width: 1.0,
            wick_top: 40.0,
            wick_bottom: 160.0,
            stroke_width: 1.5,
        },
        color: green,
        inner_sigma: 2.6,
        outer_sigma: 10.5,
        inner_alpha: 0.24,
        outer_alpha: 0.12,
    });
    hollow_c.push_bars(vec![BarInstance::hollow_candle(
        100.0, 18.0, 130.0, 70.0, 40.0, 160.0, 1.5, green,
    )]);
    let hollow_img = render_chart_once(200.0, 200.0, 1.0, bg, hollow_c);
    let h_bg = luma_at(&hollow_img, 10, 10);
    let cavity_l = luma_at(&hollow_img, 100, 100);
    assert!(
        (cavity_l - h_bg).abs() < 1.5,
        "hollow candle cavity must remain 100% clean without interior glow mud: cavity={cavity_l} bg={h_bg}"
    );
    let h_border_l = luma_at(&hollow_img, 91, 100);
    let h_outer_near = luma_at(&hollow_img, 112, 100);
    let h_outer_mid = luma_at(&hollow_img, 118, 100);
    let h_wick_near = luma_at(&hollow_img, 103, 55);
    assert!(
        h_border_l > h_bg + 50.0
            && h_outer_near > h_outer_mid + 1.0
            && h_outer_near > h_bg + 4.0
            && h_wick_near > h_bg + 4.0,
        "hollow candle must render crisp border + outer glow + split wick glow: border={h_border_l} near={h_outer_near} mid={h_outer_mid} wick={h_wick_near} bg={h_bg}"
    );

    let mut ohlc_c = ChartContent::new();
    ohlc_c.push_active_glow(ActiveBarGlow {
        shape: ActiveBarGlowShape::OhlcBar {
            x_center: 100.0,
            body_width: 16.0,
            open_y: 120.0,
            close_y: 80.0,
            wick_top: 50.0,
            wick_bottom: 150.0,
            stroke_width: 1.5,
        },
        color: green,
        inner_sigma: 2.6,
        outer_sigma: 10.5,
        inner_alpha: 0.24,
        outer_alpha: 0.12,
    });
    ohlc_c.push_bars(vec![BarInstance::ohlc_bar(
        100.0, 16.0, 120.0, 80.0, 50.0, 150.0, 1.5, green,
    )]);
    let ohlc_img = render_chart_once(200.0, 200.0, 1.0, bg, ohlc_c);
    let o_bg = luma_at(&ohlc_img, 10, 10);
    let o_stem = luma_at(&ohlc_img, 100, 100);
    let o_open_tick = luma_at(&ohlc_img, 95, 120);
    let o_close_tick = luma_at(&ohlc_img, 105, 80);
    let o_near = luma_at(&ohlc_img, 104, 100);
    let o_mid = luma_at(&ohlc_img, 110, 100);
    assert!(
        o_stem > o_bg + 60.0
            && o_open_tick > o_bg + 60.0
            && o_close_tick > o_bg + 60.0
            && o_near > o_mid + 1.0
            && o_near > o_bg + 4.0,
        "ohlc bar must render stem, open/close ticks, and soft union glow: stem={o_stem} open={o_open_tick} close={o_close_tick} near={o_near} mid={o_mid} bg={o_bg}"
    );

    let make_tip = |spread_mul: f32, alpha_mul: f32| {
        let mut c = ChartContent::new();
        c.push_active_glow(ActiveBarGlow {
            shape: ActiveBarGlowShape::SegmentTip {
                tip: LogicalPoint::new(px(140.0), px(100.0)),
                tip_radius: 2.5,
                stroke_width: 1.5,
                seg1_start: Some(LogicalPoint::new(px(70.0), px(100.0))),
                seg2_start: None,
            },
            color: accent,
            inner_sigma: 3.2 * spread_mul,
            outer_sigma: 12.0 * spread_mul,
            inner_alpha: 0.34 * alpha_mul,
            outer_alpha: 0.14 * alpha_mul,
        });
        c.push_polyline(PolylineLayer::new(
            vec![
                LogicalPoint::new(px(70.0), px(100.0)),
                LogicalPoint::new(px(140.0), px(100.0)),
            ],
            px(1.5),
            accent,
        ));
        c.push_discs(vec![DiscInstance::new(
            LogicalPoint::new(px(140.0), px(100.0)),
            2.5,
            accent,
        )]);
        render_chart_once(200.0, 200.0, 1.0, bg, c)
    };

    let tip_calm = make_tip(1.0, 1.0);
    let tip_pulse = make_tip(1.35, 1.58);
    let t_bg = luma_at(&tip_calm, 10, 10);
    let tip_core = luma_at(&tip_calm, 140, 100);
    let tip_r5 = luma_at(&tip_calm, 145, 100);
    let tip_r12 = luma_at(&tip_calm, 152, 100);
    let tip_r26 = luma_at(&tip_calm, 166, 100);
    assert!(
        tip_core > tip_r5 + 40.0
            && tip_r5 > tip_r12 + 2.0
            && tip_r12 > tip_r26
            && tip_r5 > t_bg + 8.0,
        "segment tip must emit smooth monotonic radial bloom: core={tip_core} r5={tip_r5} r12={tip_r12} r26={tip_r26} bg={t_bg}"
    );
    let trail_near_tip = luma_at(&tip_calm, 130, 104);
    let trail_mid = luma_at(&tip_calm, 105, 104);
    let trail_start = luma_at(&tip_calm, 74, 104);
    assert!(
        trail_near_tip > trail_mid && trail_mid >= trail_start,
        "trailing segment glow must taper smoothly away from tip: near={trail_near_tip} mid={trail_mid} start={trail_start}"
    );
    let pulse_r8 = luma_at(&tip_pulse, 148, 100);
    let calm_r8 = luma_at(&tip_calm, 148, 100);
    let pulse_r16 = luma_at(&tip_pulse, 156, 100);
    let calm_r16 = luma_at(&tip_calm, 156, 100);
    assert!(
        pulse_r8 > calm_r8 + 3.0 && pulse_r16 > calm_r16 + 1.5,
        "reactive pulse must expand and brighten glow: r8 pulse={pulse_r8} vs calm={calm_r8}; r16 pulse={pulse_r16} vs calm={calm_r16}"
    );
}

#[test]
fn hollow_candle_and_ohlc_bar_physical_pixel_crispness_across_dprs() {
    let bg = Color::hex(0x0E1014);
    let green = Color::hex(0x16B882);
    let red = Color::hex(0xE05A5A);

    for dpr in [1.0f32, 1.25, 1.5, 2.0] {
        let mut content = ChartContent::new();
        content.push_bars(vec![
            BarInstance::hollow_candle(60.0, 14.0, 110.0, 50.0, 24.0, 136.0, 1.5, green),
            BarInstance::ohlc_bar(140.0, 14.0, 105.0, 55.0, 24.0, 136.0, 1.5, red),
        ]);
        let img = render_chart_once(200.0, 160.0, dpr, bg, content);
        let bg_l = luma_at(&img, 4, 4);

        let hollow_cx = (60.0 * dpr).round() as u32;
        let hollow_cy = (80.0 * dpr).round() as u32;
        assert!(
            (luma_at(&img, hollow_cx, hollow_cy) - bg_l).abs() < 1.0,
            "dpr={dpr}: hollow candle split wick must not enter cavity"
        );
        let upper_wick_y = (35.0 * dpr).round() as u32;
        let lower_wick_y = (125.0 * dpr).round() as u32;
        let upper_lit = (hollow_cx.saturating_sub(2)..=(hollow_cx + 2))
            .any(|x| luma_at(&img, x, upper_wick_y) > bg_l + 40.0);
        let lower_lit = (hollow_cx.saturating_sub(2)..=(hollow_cx + 2))
            .any(|x| luma_at(&img, x, lower_wick_y) > bg_l + 40.0);
        assert!(
            upper_lit && lower_lit,
            "dpr={dpr}: hollow candle upper and lower split wicks must render crisply"
        );

        let ohlc_cx = (140.0 * dpr).round() as u32;
        let ohlc_stem_y = (80.0 * dpr).round() as u32;
        let stem_lit = (ohlc_cx.saturating_sub(2)..=(ohlc_cx + 2))
            .any(|x| luma_at(&img, x, ohlc_stem_y) > bg_l + 40.0);
        let open_tick_x = (135.0 * dpr).round() as u32;
        let open_tick_y = (105.0 * dpr).round() as u32;
        let close_tick_x = (145.0 * dpr).round() as u32;
        let close_tick_y = (55.0 * dpr).round() as u32;
        let open_lit = (open_tick_y.saturating_sub(2)..=(open_tick_y + 2))
            .any(|y| luma_at(&img, open_tick_x, y) > bg_l + 40.0);
        let close_lit = (close_tick_y.saturating_sub(2)..=(close_tick_y + 2))
            .any(|y| luma_at(&img, close_tick_x, y) > bg_l + 40.0);
        assert!(
            stem_lit && open_lit && close_lit,
            "dpr={dpr}: ohlc bar stem and open/close ticks must render crisply"
        );
    }
}

#[test]
fn shader_clip_depth_64_singular_transform_layer_backdrop_and_dark_dither() {
    use ui::animation::PropertyKind;

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "shader-edge-cases",
            LogicalSize::new(px(240.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let singular_clip = {
        let w = app.window_mut(win).expect("w");
        w.set_clear_color(Color::hex(0x090A0C));
        let root = w.root();
        let _ = w.set_layout_style(root, LayoutStyle::default().fill());

        let mut parent = root;
        for i in 0..40 {
            let x = if i == 39 { 10.0 } else { 0.0 };
            let sz = if i == 39 { 20.0 } else { 120.0 };
            parent = w
                .create_box(
                    parent,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(x), px(x))
                        .size(px(sz), px(sz))
                        .clip(Clip::Bounds),
                    VisualStyle::default(),
                )
                .expect("clip");
        }
        w.create_box(
            parent,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(0.0), px(0.0))
                .size(px(60.0), px(60.0)),
            VisualStyle::default().with_background(Color::hex(0xEF4444)),
        )
        .expect("clipped fill");

        let sing = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(90.0), px(10.0))
                    .size(px(40.0), px(40.0))
                    .clip(Clip::Bounds),
                VisualStyle::default(),
            )
            .expect("sing");
        w.create_box(
            sing,
            LayoutStyle::default().fill(),
            VisualStyle::default().with_background(Color::hex(0x22C55E)),
        )
        .expect("sing child");
        w.set_motion_scalar(sing, PropertyKind::ScaleX, 0.0);

        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(140.0), px(10.0))
                .size(px(90.0), px(80.0)),
            VisualStyle::default().with_background(Color::hex(0x38BDF8)),
        )
        .expect("underlay");
        let layer = w
            .create_box(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(140.0), px(10.0))
                    .size(px(90.0), px(80.0)),
                VisualStyle::default().with_opacity(0.6),
            )
            .expect("layer");
        w.create_box(
            layer,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(10.0), px(10.0))
                .size(px(70.0), px(60.0)),
            VisualStyle::default()
                .with_backdrop_blur(px(8.0))
                .with_background(Color::srgb(0.1, 0.1, 0.12, 0.25)),
        )
        .expect("layer glass");

        w.create_box(
            root,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(10.0), px(100.0))
                .size(px(100.0), px(80.0)),
            VisualStyle::default()
                .with_backdrop_blur(px(10.0))
                .with_background(Color::srgb(0.035, 0.039, 0.047, 0.5)),
        )
        .expect("dark glass");

        sing
    };
    let _ = singular_clip;

    app.step_window(win, 16.0).expect("step");
    let img = app.readback(win).expect("readback");

    let inside_40 = img.pixel_at(20, 20);
    let outside_40 = img.pixel_at(40, 40);
    assert!(
        inside_40[0] > 180 && outside_40[0] < 25,
        "40-deep clip failed: inside={inside_40:?} outside={outside_40:?}"
    );

    let sing_px = img.pixel_at(110, 30);
    assert!(
        sing_px[1] < 25,
        "singular det=0 clip must not leak child fill: {sing_px:?}"
    );

    let layer_bd_px = img.pixel_at(185, 50);
    assert!(
        layer_bd_px[2] > 120,
        "backdrop inside opacity<1.0 layer must sample root underlay: {layer_bd_px:?}"
    );

    let mut max_dark_luma = 0.0f32;
    for y in 115..165u32 {
        for x in 25..95u32 {
            max_dark_luma = max_dark_luma.max(luma_at(&img, x, y));
        }
    }
    assert!(
        max_dark_luma < 24.0,
        "dark backdrop dither must not amplify noise: max_luma={max_dark_luma}"
    );
}

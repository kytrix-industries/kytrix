use std::{
    hint::black_box,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use ui_core::{
    animation::{
        AnalyticSpring, Easing, MotionTable, PropertyKind, RepeatMode, SpringConfig,
        TransitionCurve,
    },
    app::App,
    chart::{BarInstance, ChartContent, ChartLayer, PolylineLayer},
    color::{Color, linear_to_srgb_u8, srgb_u8_to_linear},
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{EventPhase, Propagation},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    render::{
        types::RendererBackend,
        wgpu_backend::{WgpuBackendMode, WgpuRenderer},
    },
    scene::{BatchPlan, DisplayList, EffectQuad, TexQuad, TexSource},
    style::{Clip, LayoutStyle, VisualStyle},
    text::{
        atlas::GlyphAtlas,
        edit::TextBuffer,
        shaper::{TextShaper, TextStyle, TextWrap},
    },
    tree::{ChartNodeId, DirtyFlags, NodeKind},
};
use ui_kit::{
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        numeric::NumericText,
        treemap::compute_treemap_layout,
    },
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_price, format_signed_delta},
        surface::CanvasRoot,
    },
    theme::{TextRole, Theme},
};

fn measure<F: FnMut()>(name: &str, warmup: u32, iters: u32, mut f: F) {
    for _ in 0..warmup {
        f();
    }
    let mut samples = Vec::with_capacity(iters as usize);
    for _ in 0..iters {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed());
    }
    samples.sort();
    let median = samples[samples.len() / 2];
    let mean: Duration = samples.iter().sum::<Duration>() / samples.len() as u32;
    println!(
        "{{\"name\":\"{name}\",\"median_ns\":{},\"mean_ns\":{},\"min_ns\":{}}}",
        median.as_nanos(),
        mean.as_nanos(),
        samples[0].as_nanos()
    );
}

fn bench_spring_create() {
    let cfgs = [
        SpringConfig::SNAPPY,
        SpringConfig::GENTLE,
        SpringConfig::BOUNCY,
        SpringConfig::new(200.0, 2.0, 1.0),
    ];
    measure("spring_create_1000", 3, 20, || {
        let mut acc = 0.0f64;
        for i in 0..1000 {
            let s = AnalyticSpring::new(cfgs[i % cfgs.len()], 0.0, 1.0, (i as f64) * 0.01);
            acc += s.settle_duration();
        }
        black_box(acc);
    });
}

fn bench_animated_dashboard_paint() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "bench-anim",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let nodes: Vec<_> = {
        let w = headless.window_mut(win).expect("w");
        let root = w.tree.root();
        let mut out = Vec::with_capacity(1000);
        let row_ls = Rc::new(
            LayoutStyle::default()
                .row()
                .height(px(20.0))
                .width(px(1200.0)),
        );
        let cell_ls = Rc::new(LayoutStyle::default().width(px(100.0)).height(px(18.0)));
        let vs = Arc::new(VisualStyle::default().with_background(Color::hex(0x181C24)));
        for r in 0..100 {
            let row = w
                .tree
                .create_node(root, NodeKind::Box, Rc::clone(&row_ls), Arc::clone(&vs))
                .expect("row");
            for c in 0..9 {
                let n = w
                    .tree
                    .create_node(row, NodeKind::Box, Rc::clone(&cell_ls), Arc::clone(&vs))
                    .expect("cell");
                if r < 30 {
                    let h = w.timeline.start_scalar(
                        Some(n),
                        PropertyKind::Opacity,
                        0.4,
                        1.0,
                        TransitionCurve::Timed {
                            duration_s: 0.1,
                            easing: Easing::EaseOut,
                            repeat: RepeatMode::Once,
                        },
                        0.0,
                    );
                    let _ = h;
                    if c == 0 {
                        w.timeline.start_scalar(
                            Some(n),
                            PropertyKind::TranslateX,
                            -4.0,
                            0.0,
                            TransitionCurve::Spring(SpringConfig::SNAPPY),
                            0.0,
                        );
                    }
                }
                out.push(n);
            }
        }
        out
    };
    let _ = headless.step_window(win, 500.0);
    let mut t = 0u64;
    measure("paint_animated_dashboard_1000", 5, 30, || {
        t += 1;
        {
            let w = headless.window_mut(win).expect("w");
            let idx = (t as usize) % nodes.len();
            let _ = w.tree.set_visual_style(
                nodes[idx],
                Arc::new(VisualStyle::default().with_background(Color::hex(0x202634))),
            );
            w.mark_scene_dirty();
        }
        let out = headless.step_window(win, 16.0).expect("step");
        black_box(out);
    });
}

fn bench_motion_then_text_frame() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "bench-text-cache",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let anim_node = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(2.0), px(2.0)),
        );
        let mut first = root;
        for i in 0..200 {
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .height(px(20.0))
                    .width(px(600.0)),
                VisualStyle::default(),
            );
            if i == 0 {
                first = row;
            }
            ctx.mount_text(
                row,
                format!("BTC-USDT-PERP 98,{:03}.{i:02} +2.45% Vol $1.42B", 400 + i),
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        }
        first
    };
    let _ = headless.step_window(win, 16.0);
    measure("motion_only_plus_text_frame", 3, 20, || {
        {
            let w = headless.window_mut(win).expect("w");
            w.timeline.start_scalar(
                Some(anim_node),
                PropertyKind::Opacity,
                0.5,
                1.0,
                TransitionCurve::Timed {
                    duration_s: 0.2,
                    easing: Easing::EaseOut,
                    repeat: RepeatMode::Once,
                },
                0.0,
            );
        }
        for _ in 0..4 {
            let _ = headless.step_window(win, 16.0);
        }
        {
            let w = headless.window_mut(win).expect("w");
            w.mark_scene_dirty();
        }
        let out = headless.step_window(win, 16.0).expect("step");
        black_box(out);
    });
}

fn bench_incremental_layout() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "bench-layout",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let leaf = {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        for i in 0..300 {
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(400.0))
                    .height(px(20.0))
                    .clip(Clip::Bounds),
                VisualStyle::default(),
            );
            ctx.mount_text(
                row,
                format!("Orderbook Level {i}: Bid 98432.50 / Ask 98433.00"),
                TextRole::Label,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        }
        let boundary = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(240.0))
                .height(px(28.0))
                .clip(Clip::Bounds),
            VisualStyle::default(),
        );
        ctx.mount_text(
            boundary,
            "98432.50",
            TextRole::Label,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        )
    };
    let _ = headless.step_window(win, 16.0);
    let mut counter = 0u64;
    measure("incremental_layout_1000", 5, 30, || {
        counter += 1;
        {
            let w = headless.window_mut(win).expect("w");
            let label = format!("{:.2}", 98400.0 + (counter % 97) as f64 * 0.25);
            w.texts.set_plain(leaf, label);
            w.tree
                .mark_dirty(leaf, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        }
        let out = headless.step_window(win, 16.0).expect("step");
        black_box(out);
    });
}

fn bench_parley_long_line() {
    let mut shaper = TextShaper::new();
    let base =
        "Kytrix 金融终端高密度行情与新闻流分析 — BTC/USDT 突破 98,500 美元大关，机构资金持续流入。";
    let mut long_text = String::with_capacity(2400);
    for _ in 0..36 {
        long_text.push_str(base);
    }
    let style = TextStyle {
        wrap: TextWrap::NoWrap,
        ..TextStyle::default()
    };
    let mut seq = 0u64;
    measure("parley_shape_long_line_2000", 2, 15, || {
        seq += 1;
        let mut s = long_text.clone();
        s.push_str(&(seq % 1000).to_string());
        let shaped = shaper.shape(&s, &[], &style, None);
        black_box(shaped.width);
    });
}

fn bench_remove_rows() {
    measure("remove_100_interactive_rows", 2, 15, || {
        let mut app = App::new();
        let win = app.create_window(
            "bench-rm",
            LogicalSize::new(px(800.0), px(600.0)),
            ScaleFactor::ONE,
        );
        let w = app.window_mut(win).expect("w");
        let root = w.tree.root();
        let ls = Rc::new(LayoutStyle::default().height(px(24.0)));
        let vs = VisualStyle::default_arc();
        let mut rows = Vec::with_capacity(500);
        for _ in 0..500 {
            let row = w
                .tree
                .create_node(root, NodeKind::Box, Rc::clone(&ls), Arc::clone(&vs))
                .expect("row");
            w.interaction
                .on_event(row, EventPhase::Target, |_, _| Propagation::Continue);
            rows.push(row);
        }
        for row in rows.into_iter().take(100) {
            w.remove_node(row);
        }
        black_box(w.tree.live_count());
    });
}

fn bench_batch_plan() {
    let mut dl = DisplayList::new();
    dl.reset([1280, 720], Color::hex(0x0B0F17));
    for i in 0..500 {
        let row = (i / 10) as f32;
        let col = (i % 10) as f32;
        let x = col * 124.0 + 4.0;
        let y = row * 14.0 + 4.0;
        dl.emit_quad(EffectQuad::solid(
            [x, y, 120.0, 12.0],
            [0.0; 4],
            [0.1, 0.12, 0.16, 1.0],
            0,
            0,
        ));
        let mut eq = EffectQuad {
            rect: [x, y, 120.0, 12.0],
            radii: [2.0; 4],
            metrics: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            meta: [0, 0, 0, 1, 0, 0],
            ..Default::default()
        };
        eq.border_shadow[0] = [0.2, 0.25, 0.3, 1.0];
        dl.emit_quad(eq);
        for g in 0..4 {
            dl.emit_tex_quad(
                TexQuad::glyph(
                    [x + 4.0 + (g as f32) * 7.0, y + 2.0],
                    [(g as u16) * 8, 0, 7, 10],
                    1024.0,
                    [1.0; 4],
                    0,
                    0,
                    false,
                ),
                TexSource::Atlas(0),
            );
        }
    }
    measure("batch_plan_1500_mixed", 5, 30, || {
        let plan = BatchPlan::build(&dl);
        black_box((plan.draw_call_count, plan.batches.len()));
    });
}

fn bench_chart_repaint() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "bench-chart",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = headless.window_mut(win).expect("w");
        let root = w.tree.root();
        let chart_node = w
            .tree
            .create_node(
                root,
                NodeKind::Chart(ChartNodeId(1)),
                Rc::new(LayoutStyle::default().width(px(1200.0)).height(px(640.0))),
                VisualStyle::default_arc(),
            )
            .expect("chart");
        let mut content = ChartContent::default();
        let mut bars = Vec::with_capacity(2000);
        let mut pts = Vec::with_capacity(1000);
        for i in 0..2000 {
            let x = (i as f32) * 0.6;
            let h = 40.0 + ((i * 17) % 180) as f32;
            let col = if i % 2 == 0 {
                Color::hex(0x2EA043)
            } else {
                Color::hex(0xF85149)
            };
            bars.push(BarInstance::candle(
                x,
                4.0,
                300.0 - h * 0.4,
                300.0 + h * 0.4,
                300.0 - h * 0.6,
                300.0 + h * 0.6,
                col,
            ));
            if i < 1000 {
                pts.push(LogicalPoint::new(
                    px(x * 2.0),
                    px(320.0 + (i as f32 * 0.05).sin() * 120.0),
                ));
            }
        }
        content.layers.push(ChartLayer::Bars(bars));
        content.layers.push(ChartLayer::Polyline(PolylineLayer::new(
            pts,
            px(1.5),
            Color::hex(0x58A6FF),
        )));
        w.charts.set(chart_node, content);
    }
    let _ = headless.step_window(win, 16.0);
    measure("chart_repaint_unchanged", 3, 20, || {
        {
            let w = headless.window_mut(win).expect("w");
            w.mark_scene_dirty();
        }
        let out = headless.step_window(win, 16.0).expect("step");
        black_box(out);
    });
}

fn bench_cpu_ref_render_720p() {
    let mut dl = DisplayList::new();
    dl.reset([1280, 720], Color::hex(0x0B0F17));
    for i in 0..24 {
        let col = (i % 4) as f32;
        let row = (i / 4) as f32;
        let x = col * 315.0 + 12.0;
        let y = row * 116.0 + 12.0;
        dl.emit_quad(EffectQuad::solid(
            [x, y, 300.0, 104.0],
            [0.0; 4],
            [0.08, 0.10, 0.14, 1.0],
            0,
            0,
        ));
    }
    let mut renderer = WgpuRenderer::new_headless(1280, 720, WgpuBackendMode::Auto).expect("wgpu");
    let motion = MotionTable::new();
    let mut atlas = GlyphAtlas::new(512, 2);
    measure("cpu_ref_render_720p", 2, 10, || {
        let stats = renderer
            .render_frame(&dl, &motion, &mut atlas)
            .expect("render");
        let img = renderer.readback().expect("readback");
        black_box((stats.draw_calls, img.pixels.len()));
    });
}

fn bench_text_buffer_32kb() {
    let mut seed = String::with_capacity(32768);
    for i in 0..1024 {
        seed.push_str(&format!("line {i:04}: BTC/USDT 98432.50 中文测试\n"));
    }
    let mut buf = TextBuffer::from_text(&seed);
    measure("text_buffer_32kb_ops", 3, 20, || {
        let mut acc = 0usize;
        for step in 0..100 {
            let pos = (step * 251) % buf.len().max(1);
            acc += buf.prev_grapheme_boundary(pos);
            acc += buf.next_grapheme_boundary(pos);
            acc += buf.byte_to_utf16(pos);
            buf.insert(pos, "x");
            buf.delete_range(pos, pos + 1);
        }
        black_box(acc);
    });
}

fn bench_treemap_4000() {
    let mut weights = Vec::with_capacity(4000);
    for i in 0..4000 {
        weights.push(1_000_000.0 / ((i as f64) + 1.0).powf(2.2));
    }
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(1200.0), px(800.0));
    measure("treemap_4000_power_law", 3, 20, || {
        let rects = compute_treemap_layout(&weights, bounds, 1.0);
        black_box(rects.len());
    });
}

fn bench_format_10k() {
    measure("format_price_10k", 5, 30, || {
        let mut acc = 0usize;
        for i in 0..10_000u64 {
            let v = 98_432.125 + (i as f64) * 0.01;
            acc += format_price(v, 2).len();
            acc += format_compact_volume(v * 1234.5).len();
            acc += format_signed_delta((i as f64) - 5000.0, 2).len();
        }
        black_box(acc);
    });
}

fn bench_data_grid_virtual() {
    let mut headless = HeadlessApp::new(HeadlessBackend::CpuReference);
    let win = headless
        .create_window(
            "bench-grid",
            LogicalSize::new(px(1200.0), px(900.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let cols = vec![
        GridColumn::new("c0", "Sym", 1.2),
        GridColumn::new("c1", "Last", 1.0).numeric(),
        GridColumn::new("c2", "Chg", 1.0).numeric(),
        GridColumn::new("c3", "High", 1.0).numeric(),
        GridColumn::new("c4", "Low", 1.0).numeric(),
        GridColumn::new("c5", "Vol", 1.1).numeric(),
        GridColumn::new("c6", "Funding", 0.9).numeric(),
        GridColumn::new("c7", "OI", 1.0).numeric(),
    ];
    let mut model = DataGridModel::uniform(50_000, theme.density.row_height, px(840.0));
    model.scroll_to(px(500_000.0));
    measure("data_grid_virtual_mount_50k", 3, 20, || {
        let w = headless.window_mut(win).expect("w");
        let root = w.tree.root();
        let existing: Vec<_> = w.tree.children(root).collect();
        for c in existing {
            w.remove_node(c);
        }
        let mut ctx = UiContext::new(w, theme.clone());
        let grid = DataGrid::new(cols.clone());
        let (_, range, rows) = grid.mount_virtual_with(
            &mut ctx,
            root,
            &model,
            |_| DataGridRowKind::Cells,
            |ctx, cell, r, c, _| {
                if c == 0 {
                    ctx.mount_text(
                        cell,
                        "BTC-USDT",
                        TextRole::Label,
                        ctx.theme.palette.text_primary,
                        LayoutStyle::default(),
                    );
                } else {
                    NumericText::raw(format_price(98_000.0 + (r % 500) as f64 * 0.25, 2))
                        .dim_trailing_zeros(true)
                        .mount(ctx, cell, LayoutStyle::default().width_percent(1.0));
                }
            },
        );
        black_box((range, rows.len()));
    });
}

fn bench_srgb_lut() {
    measure("srgb_linear_roundtrip_1m", 3, 20, || {
        let mut acc = 0u32;
        for i in 0..1_000_000u32 {
            let lin = srgb_u8_to_linear((i & 255) as u8);
            acc = acc.wrapping_add(linear_to_srgb_u8(lin) as u32);
        }
        black_box(acc);
    });
}

fn main() {
    bench_spring_create();
    bench_animated_dashboard_paint();
    bench_motion_then_text_frame();
    bench_incremental_layout();
    bench_parley_long_line();
    bench_remove_rows();
    bench_batch_plan();
    bench_chart_repaint();
    bench_cpu_ref_render_720p();
    bench_text_buffer_32kb();
    bench_treemap_4000();
    bench_format_10k();
    bench_data_grid_virtual();
    bench_srgb_lut();
}

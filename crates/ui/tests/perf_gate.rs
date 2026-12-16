use std::{
    cell::Cell,
    hint::black_box,
    rc::Rc,
    time::{Duration, Instant},
};

use smol_str::SmolStr;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{App, Window},
    chart::{BarInstance, ChartContent, ChartLayer, PolylineLayer},
    color::Color,
    controls::{navigation::ScrollArea, scrollbar::OverlayScrollbar},
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        numeric::NumericText,
        treemap::compute_treemap_layout,
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, format::format_price, surface::CanvasRoot},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    resources::{DecodedImage, ResourceManager},
    style::{Clip, LayoutStyle, VisualStyle},
    theme::{TextRole, Theme},
    tree::ScrollAxes,
};

struct Invariant {
    name: &'static str,
    actual: u64,
    limit: u64,
    passed: bool,
}

struct Metric {
    name: &'static str,
    median_us: f64,
    max_us_redline: f64,
}

fn measure_median_us(warmup: usize, iters: usize, mut f: impl FnMut()) -> f64 {
    let (w, n) = if cfg!(debug_assertions) {
        (1, 3)
    } else {
        (warmup, iters)
    };
    for _ in 0..w {
        f();
    }
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        f();
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

fn measure_median_batched_us(warmup: usize, iters: usize, mut f: impl FnMut()) -> f64 {
    if cfg!(debug_assertions) {
        f();
        let mut samples: Vec<Duration> = Vec::with_capacity(3);
        for _ in 0..3 {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed());
        }
        samples.sort();
        return samples[samples.len() / 2].as_secs_f64() * 1_000_000.0;
    }
    for _ in 0..warmup {
        f();
    }
    let mut batch = 1usize;
    loop {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
        if elapsed_us >= 250.0 || batch >= 16_384 {
            break;
        }
        batch = (batch * 2).min(16_384);
    }
    let mut samples: Vec<f64> = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        for _ in 0..batch {
            f();
        }
        samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn format_json(backend: &str, invariants: &[Invariant], metrics: &[Metric]) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("{\"os\":\"");
    out.push_str(std::env::consts::OS);
    out.push_str("\",\"arch\":\"");
    out.push_str(std::env::consts::ARCH);
    out.push_str("\",\"backend\":\"");
    out.push_str(backend);
    out.push_str("\",\"invariants\":[");
    for (i, inv) in invariants.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{}\",\"actual\":{},\"limit\":{},\"passed\":{}}}",
            inv.name, inv.actual, inv.limit, inv.passed
        ));
    }
    out.push_str("],\"metrics\":[");
    for (i, m) in metrics.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{}\",\"median_us\":{:.3},\"max_us_redline\":{:.3}}}",
            m.name, m.median_us, m.max_us_redline
        ));
    }
    out.push_str("]}");
    out
}

fn spin_warmup_cpu() {
    if cfg!(debug_assertions) {
        return;
    }
    let start = Instant::now();
    let mut acc = 0x9E37_79B9_7F4A_7C15u64;
    while start.elapsed() < Duration::from_millis(40) {
        for _ in 0..1024 {
            acc = black_box(
                acc.wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407),
            );
        }
    }
    black_box(acc);
}

#[test]
fn perf_gate_suite() {
    spin_warmup_cpu();
    let mut invariants = Vec::new();
    let mut metrics = Vec::new();

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "perf-gate-dashboard",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("wgpu headless window");

    let (anim_node, leaf_text, a11y_target) = {
        let w = headless.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut first_cell = root;
        let mut last_btn = root;
        for r in 0..80 {
            let row = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1200.0))
                    .height(px(18.0))
                    .clip(Clip::Bounds),
                VisualStyle::default().with_background(Color::hex(0x141923)),
            );
            for c in 0..10 {
                let cell = ctx.mount_box(
                    row,
                    LayoutStyle::default().width(px(110.0)).height(px(16.0)),
                    VisualStyle::default().with_background(Color::hex(0x1C2331)),
                );
                ctx.set_a11y(cell, accesskit::Role::Button, format!("c-{r}-{c}"), None);
                if r == 0 && c == 0 {
                    first_cell = cell;
                }
                last_btn = cell;
            }
        }
        let boundary = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width(px(260.0))
                .height(px(24.0))
                .clip(Clip::Bounds),
            VisualStyle::default(),
        );
        let text_node = ctx.mount_text(
            boundary,
            "BTC-USDT 98,432.50",
            TextRole::ControlLabel,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        (first_cell, text_node, last_btn)
    };

    let init_out = headless.step_window(win, 16.0).expect("init frame");
    let backend = init_out.render_stats.backend_name;
    let draw_calls = init_out.render_stats.draw_calls as u64;
    invariants.push(Invariant {
        name: "dashboard_800_draw_calls",
        actual: draw_calls,
        limit: 16,
        passed: draw_calls > 0 && draw_calls <= 16,
    });

    let steady_out = headless.step_window(win, 16.0).expect("idle frame 1");
    let mut idle_rendered = u64::from(!steady_out.idle);
    for _ in 0..5 {
        let o = headless.step_window(win, 16.0).expect("idle frame");
        if !o.idle {
            idle_rendered += 1;
        }
    }
    invariants.push(Invariant {
        name: "idle_frames_rendered",
        actual: idle_rendered,
        limit: 0,
        passed: idle_rendered == 0,
    });

    let steady_atlas_upload = {
        headless.window_mut(win).expect("w").mark_scene_dirty();
        let o = headless.step_window(win, 16.0).expect("steady repaint");
        o.render_stats.atlas_upload_bytes as u64
    };
    invariants.push(Invariant {
        name: "glyph_atlas_steady_upload_bytes",
        actual: steady_atlas_upload,
        limit: 0,
        passed: steady_atlas_upload == 0,
    });

    {
        let w = headless.window_mut(win).expect("w");
        w.animate_scalar(
            Some(anim_node),
            PropertyKind::Opacity,
            0.3,
            1.0,
            TransitionCurve::Timed {
                duration_s: 60.0,
                easing: Easing::Linear,
                repeat: RepeatMode::Infinite,
            },
            0.0,
        );
    }
    let _ = headless.step_window(win, 16.0).expect("motion prime");
    let rebuilds_before = headless.batch_rebuilds(win);
    let mut motion_layout_count = 0u64;
    let mut motion_paint_count = 0u64;
    let motion_only_us = measure_median_us(3, 25, || {
        let o = headless.step_window(win, 16.0).expect("motion step");
        if o.did_layout {
            motion_layout_count += 1;
        }
        if o.did_paint {
            motion_paint_count += 1;
        }
        black_box(o.motion_only_update);
    });
    let rebuilds_delta = headless.batch_rebuilds(win) - rebuilds_before;
    invariants.push(Invariant {
        name: "motion_only_batch_rebuilds",
        actual: rebuilds_delta,
        limit: 0,
        passed: rebuilds_delta == 0,
    });
    invariants.push(Invariant {
        name: "motion_only_layout_runs",
        actual: motion_layout_count,
        limit: 0,
        passed: motion_layout_count == 0,
    });
    invariants.push(Invariant {
        name: "motion_only_paint_runs",
        actual: motion_paint_count,
        limit: 0,
        passed: motion_paint_count == 0,
    });
    metrics.push(Metric {
        name: "motion_only_step_800_us",
        median_us: motion_only_us,
        max_us_redline: 50_000.0,
    });

    headless
        .window_mut(win)
        .expect("w")
        .cancel_node_animations(anim_node);
    let _ = headless.step_window(win, 16.0).expect("settle");

    let mut seq = 0u64;
    let inc_layout_us = measure_median_us(3, 20, || {
        seq += 1;
        let w = headless.window_mut(win).expect("w");
        let _ = w.set_text(
            leaf_text,
            format!("BTC-USDT {:.2}", 98400.0 + (seq % 97) as f64),
        );
        let o = headless.step_window(win, 16.0).expect("layout step");
        black_box(o.layout_report.roots_computed);
    });
    metrics.push(Metric {
        name: "incremental_layout_800_us",
        median_us: inc_layout_us,
        max_us_redline: 100_000.0,
    });

    headless.activate_a11y(win);
    let full_update = headless.take_a11y_update(win).expect("initial a11y");
    let full_nodes = full_update.nodes.len() as u64;
    let mut last_inc_nodes = 0u64;
    let mut a11y_seq = 0u64;
    let a11y_inc_us = measure_median_batched_us(3, 25, || {
        for _ in 0..20 {
            a11y_seq += 1;
            headless
                .window_mut(win)
                .expect("w")
                .set_a11y_value(a11y_target, Some(SmolStr::from(format!("v{a11y_seq}"))));
            let upd = headless.take_a11y_update(win).expect("inc a11y");
            last_inc_nodes = upd.nodes.len() as u64;
            black_box(last_inc_nodes);
        }
    }) / 20.0;
    invariants.push(Invariant {
        name: "a11y_incremental_dirty_nodes",
        actual: last_inc_nodes,
        limit: 4,
        passed: full_nodes > 500 && (1..=4).contains(&last_inc_nodes),
    });
    metrics.push(Metric {
        name: "a11y_incremental_1_of_800_us",
        median_us: a11y_inc_us,
        max_us_redline: 10_000.0,
    });

    let mut rm = ResourceManager::new(1024 * 64);
    for i in 0..8 {
        let mut rgba = vec![0u8; 64 * 64 * 4];
        rgba[0] = i as u8;
        rgba[3] = 255;
        rm.register_decoded_image(DecodedImage::from_srgb_rgba8(64, 64, rgba));
    }
    invariants.push(Invariant {
        name: "resource_lru_budget_enforced",
        actual: rm.used_bytes() as u64,
        limit: rm.budget_bytes() as u64,
        passed: rm.used_bytes() <= rm.budget_bytes() && rm.eviction_count() > 0,
    });

    let reactive_us = {
        let mut app = App::new();
        let id = app.create_window(
            "rx",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        );
        let mut w = Window::new(
            id,
            "rx",
            LogicalSize::new(px(640.0), px(480.0)),
            ScaleFactor::ONE,
        );
        let mut rt = ReactiveRuntime::new();
        let sig = rt.create_signal(0usize);
        let acc = Rc::new(Cell::new(0usize));
        for _ in 0..100 {
            let a = Rc::clone(&acc);
            rt.create_effect(&mut w, None, move |rt, _| {
                a.set(a.get().wrapping_add(*rt.read(sig).expect("sig")));
            });
        }
        let mut i = 0usize;
        let us = measure_median_batched_us(5, 30, || {
            for _ in 0..20 {
                i = i.wrapping_add(1);
                rt.write(sig, i);
                rt.flush(&mut w);
            }
        });
        black_box(acc.get());
        us / 20.0
    };
    metrics.push(Metric {
        name: "reactive_fanout_100_us",
        median_us: reactive_us,
        max_us_redline: 5_000.0,
    });

    let chart_us = {
        let cwin = headless
            .create_window(
                "perf-chart",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("chart win");
        {
            let w = headless.window_mut(cwin).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = ctx.root();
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
            ctx.mount_chart(
                root,
                content,
                LayoutStyle::default().width(px(1200.0)).height(px(640.0)),
            );
        }
        let _ = headless.step_window(cwin, 16.0).expect("chart init");
        measure_median_us(2, 15, || {
            headless.window_mut(cwin).expect("w").mark_scene_dirty();
            let o = headless.step_window(cwin, 16.0).expect("chart step");
            black_box(o.render_stats.chart_triangles);
        })
    };
    metrics.push(Metric {
        name: "chart_2000_candles_wgpu_us",
        median_us: chart_us,
        max_us_redline: 150_000.0,
    });

    let treemap_us = {
        let weights: Vec<f64> = (0..4000)
            .map(|i| 1_000_000.0 / ((i as f64) + 1.0).powf(2.2))
            .collect();
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(1200.0), px(800.0));
        measure_median_batched_us(2, 15, || {
            let rects = compute_treemap_layout(&weights, bounds, 1.0);
            black_box(rects.len());
        })
    };
    metrics.push(Metric {
        name: "treemap_4000_us",
        median_us: treemap_us,
        max_us_redline: 50_000.0,
    });

    let grid_us = {
        let gwin = headless
            .create_window(
                "perf-grid",
                LogicalSize::new(px(1200.0), px(900.0)),
                ScaleFactor::ONE,
            )
            .expect("grid win");
        let theme = Theme::dark();
        let cols = vec![
            GridColumn::new("c0", "Sym", 1.2),
            GridColumn::new("c1", "Last", 1.0).numeric(),
            GridColumn::new("c2", "Chg", 1.0).numeric(),
            GridColumn::new("c3", "High", 1.0).numeric(),
            GridColumn::new("c4", "Low", 1.0).numeric(),
            GridColumn::new("c5", "Vol", 1.1).numeric(),
        ];
        let mut model = DataGridModel::uniform(50_000, theme.chrome.row_height, px(840.0));
        model.scroll_to(px(500_000.0));
        measure_median_us(2, 15, || {
            let w = headless.window_mut(gwin).expect("w");
            let root = w.root();
            w.clear_children(root);
            let mut ctx = UiContext::new(w, theme.clone());
            let grid = DataGrid::new(cols.clone()).mount(&mut ctx, root);
            let (range, rows) = grid.sync_rows(
                &mut ctx,
                &model,
                |_| DataGridRowKind::Cells,
                |ctx, cell, r, c, _| {
                    if c == 0 {
                        ctx.mount_text(
                            cell,
                            "BTC-USDT",
                            TextRole::ControlLabel,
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
        })
    };
    metrics.push(Metric {
        name: "virtual_grid_50k_mount_us",
        median_us: grid_us,
        max_us_redline: 50_000.0,
    });

    {
        let win1080 = headless
            .create_window(
                "perf-terminal-1080p",
                LogicalSize::new(px(1920.0), px(1080.0)),
                ScaleFactor::ONE,
            )
            .expect("1080p terminal window");
        let quote_node = {
            let w = headless.window_mut(win1080).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            let header = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .row()
                    .width(px(1920.0))
                    .height(px(48.0)),
                VisualStyle::default()
                    .with_background(Color::hex(0x18181C))
                    .with_backdrop_blur(px(10.0)),
            );
            let quote = ctx.mount_text(
                header,
                "BTC-USDT 98,432.50",
                TextRole::ControlLabel,
                ctx.theme.palette.text_primary,
                LayoutStyle::default().width(px(220.0)).height(px(24.0)),
            );
            for r in 0..40 {
                let row = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .row()
                        .width(px(1920.0))
                        .height(px(22.0))
                        .clip(Clip::Bounds),
                    VisualStyle::default().with_background(Color::hex(0x141923)),
                );
                for c in 0..8 {
                    let _ = ctx.mount_box(
                        row,
                        LayoutStyle::default().width(px(220.0)).height(px(18.0)),
                        VisualStyle::default().with_background(if (r + c) % 2 == 0 {
                            Color::hex(0x1C2331)
                        } else {
                            Color::hex(0x18202D)
                        }),
                    );
                }
            }
            quote
        };
        let _ = headless.step_window(win1080, 16.0).expect("1080p init");
        let full_1080_us = measure_median_us(2, 15, || {
            headless.window_mut(win1080).expect("w").mark_scene_dirty();
            let o = headless.step_window(win1080, 16.0).expect("1080p full");
            black_box(o.render_stats.draw_calls);
        });
        #[cfg(target_os = "windows")]
        let tel_before_tick = headless.gpu_telemetry(win1080).unwrap_or_default();
        let mut tick_seq = 0u64;
        let partial_1080_us = measure_median_us(3, 25, || {
            tick_seq += 1;
            let _ = headless
                .window_mut(win1080)
                .expect("w")
                .set_text_paint_only(
                    quote_node,
                    format!("BTC-USDT {:.2}", 98_400.0 + (tick_seq % 99) as f64),
                );
            let o = headless.step_window(win1080, 16.0).expect("1080p tick");
            black_box(o.render_stats.draw_calls);
        });
        #[cfg(target_os = "windows")]
        let tel_after_tick = headless.gpu_telemetry(win1080).unwrap_or_default();
        metrics.push(Metric {
            name: "terminal_1080p_full_repaint_us",
            median_us: full_1080_us,
            max_us_redline: 50_000.0,
        });
        metrics.push(Metric {
            name: "terminal_1080p_partial_quote_tick_us",
            median_us: partial_1080_us,
            max_us_redline: 35_000.0,
        });
        #[cfg(target_os = "windows")]
        {
            let allocs_delta = tel_after_tick
                .gpu_alloc_count
                .saturating_sub(tel_before_tick.gpu_alloc_count);
            let partial_delta = tel_after_tick
                .partial_scissor_frames
                .saturating_sub(tel_before_tick.partial_scissor_frames);
            let vram_mib = tel_after_tick.committed_gpu_bytes / (1024 * 1024);
            invariants.push(Invariant {
                name: "d3d12_command_allocator_count",
                actual: tel_after_tick.command_allocators as u64,
                limit: 2,
                passed: tel_after_tick.command_allocators == 2,
            });
            invariants.push(Invariant {
                name: "d3d12_max_in_flight_frames",
                actual: tel_after_tick.max_in_flight as u64,
                limit: 2,
                passed: tel_after_tick.max_in_flight <= 2,
            });
            invariants.push(Invariant {
                name: "d3d12_partial_scissor_active",
                actual: partial_delta,
                limit: 1,
                passed: partial_delta >= 1,
            });
            invariants.push(Invariant {
                name: "d3d12_steady_quote_tick_gpu_allocs",
                actual: allocs_delta,
                limit: 0,
                passed: allocs_delta == 0,
            });
            invariants.push(Invariant {
                name: "d3d12_committed_vram_mib",
                actual: vram_mib,
                limit: 96,
                passed: vram_mib <= 96,
            });
        }
        headless
            .trim_idle_resources(win1080)
            .expect("trim idle resources");
    }

    {
        let swin = headless
            .create_window(
                "perf-overlay-scrollbar",
                LogicalSize::new(px(640.0), px(400.0)),
                ScaleFactor::ONE,
            )
            .expect("scrollbar win");
        let (sa, manual_sb) = {
            let w = headless.window_mut(swin).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(
                &mut ctx,
                LayoutStyle::default().row().gap(px(16.0), px(0.0)),
            );
            let sa = ScrollArea::new()
                .layout(LayoutStyle::default().size(px(240.0), px(200.0)))
                .axes(ScrollAxes::Vertical)
                .mount(&mut ctx, root);
            ctx.mount_box(
                sa.viewport(),
                LayoutStyle::default()
                    .width_percent(1.0)
                    .height(px(1200.0))
                    .flex_shrink(0.0),
                VisualStyle::default(),
            );
            let manual_host = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .size(px(240.0), px(200.0))
                    .relative()
                    .overflow_hidden(),
                VisualStyle::default(),
            );
            let manual_sb = OverlayScrollbar::vertical().mount(&mut ctx, manual_host, |_| {});
            (sa, manual_sb)
        };
        let _ = headless.step_window(swin, 16.0).expect("sb init");
        {
            let w = headless.window_mut(swin).expect("w");
            manual_sb.sync(w, 200.0, 1000.0, 0.0);
        }
        let _ = headless.step_window(swin, 16.0).expect("manual sb init");

        let host_r = headless
            .window(swin)
            .expect("w")
            .node_screen_rect(sa.outer());
        let host_right = host_r.origin.x.0 + host_r.size.width.0;
        let host_y = host_r.origin.y.0;

        let mut noop_non_idle = 0u64;
        for delta in [0.0f32, 0.02, 0.08] {
            {
                let w = headless.window_mut(swin).expect("w");
                manual_sb.sync(w, 200.0, 1000.0 + delta, 0.0);
            }
            let o = headless.step_window(swin, 16.0).expect("noop sync step");
            if !o.idle {
                noop_non_idle += 1;
            }
        }
        invariants.push(Invariant {
            name: "scrollbar_noop_sync_non_idle",
            actual: noop_non_idle,
            limit: 0,
            passed: noop_non_idle == 0,
        });

        let mut overflow_toggle_layouts = 0u64;
        for ct in [150.0f32, 1000.0] {
            {
                let w = headless.window_mut(swin).expect("w");
                manual_sb.sync(w, 200.0, ct, 0.0);
            }
            let o = headless.step_window(swin, 16.0).expect("overflow toggle");
            if o.did_layout {
                overflow_toggle_layouts += 1;
            }
        }
        invariants.push(Invariant {
            name: "scrollbar_overflow_toggle_layouts",
            actual: overflow_toggle_layouts,
            limit: 0,
            passed: overflow_toggle_layouts == 0,
        });

        let mut wheel_pulse_layouts = 0u64;
        headless.inject_input(
            swin,
            InputKind::Scroll {
                position: LogicalPoint::new(px(host_r.origin.x.0 + 40.0), px(host_y + 40.0)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(80.0))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        for dt in [16.0, 500.0, 120.0, 200.0] {
            let o = headless.step_window(swin, dt).expect("wheel pulse");
            if o.did_layout {
                wheel_pulse_layouts += 1;
            }
        }
        invariants.push(Invariant {
            name: "scrollbar_wheel_pulse_layouts",
            actual: wheel_pulse_layouts,
            limit: 0,
            passed: wheel_pulse_layouts == 0,
        });

        let rebuilds_before_hover = headless.batch_rebuilds(swin);
        let mut hover_expand_layouts = 0u64;
        let mut hover_anim_paint_or_layout = 0u64;
        headless.inject_input(
            swin,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(host_right - 4.0), px(host_y + 40.0)),
                modifiers: Modifiers::empty(),
            },
        );
        let hover_motion_us = measure_median_us(3, 25, || {
            let o = headless.step_window(swin, 1.0).expect("hover expand anim");
            if o.did_layout {
                hover_expand_layouts += 1;
            }
            if o.did_layout || o.did_paint || !o.motion_only_update {
                hover_anim_paint_or_layout += 1;
            }
            black_box(o.motion_only_update);
        });
        for _ in 0..8 {
            let o = headless.step_window(swin, 20.0).expect("hover settle");
            if o.did_layout {
                hover_expand_layouts += 1;
            }
        }
        let hover_expand_rebuilds = headless.batch_rebuilds(swin) - rebuilds_before_hover;
        invariants.push(Invariant {
            name: "scrollbar_hover_expand_layouts",
            actual: hover_expand_layouts,
            limit: 0,
            passed: hover_expand_layouts == 0,
        });
        invariants.push(Invariant {
            name: "scrollbar_hover_expand_rebuilds",
            actual: hover_expand_rebuilds,
            limit: 0,
            passed: hover_expand_rebuilds == 0,
        });
        invariants.push(Invariant {
            name: "scrollbar_hover_anim_paint_or_layout",
            actual: hover_anim_paint_or_layout,
            limit: 0,
            passed: hover_anim_paint_or_layout == 0,
        });

        let sb = sa.vertical_scrollbar().expect("sa vertical sb").clone();
        let hit_r = headless
            .window(swin)
            .expect("w")
            .node_motion(sb.hit_target())
            .rect_override()
            .expect("hit rect");
        let hx = hit_r[0] + hit_r[2] * 0.5;
        let hy = hit_r[1] + hit_r[3] * 0.5;
        let mut drag_layouts = 0u64;
        headless.inject_input(
            swin,
            InputKind::PointerDown {
                position: LogicalPoint::new(px(hx), px(hy)),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let o_down = headless.step_window(swin, 16.0).expect("drag down");
        if o_down.did_layout {
            drag_layouts += 1;
        }
        for dy in [15.0f32, 30.0, 45.0] {
            headless.inject_input(
                swin,
                InputKind::PointerMove {
                    position: LogicalPoint::new(px(hx), px(hy + dy)),
                    modifiers: Modifiers::empty(),
                },
            );
            let o_move = headless.step_window(swin, 16.0).expect("drag move");
            if o_move.did_layout {
                drag_layouts += 1;
            }
        }
        headless.inject_input(
            swin,
            InputKind::PointerUp {
                position: LogicalPoint::new(px(hx), px(hy + 45.0)),
                button: PointerButton::Primary,
                modifiers: Modifiers::empty(),
            },
        );
        let o_up = headless.step_window(swin, 16.0).expect("drag up");
        if o_up.did_layout {
            drag_layouts += 1;
        }
        invariants.push(Invariant {
            name: "scrollbar_drag_layouts",
            actual: drag_layouts,
            limit: 0,
            passed: drag_layouts == 0,
        });

        let sync_noop_us = {
            let w = headless.window_mut(swin).expect("w");
            measure_median_batched_us(10, 40, || {
                for _ in 0..50 {
                    manual_sb.sync(w, 200.0, 1000.0, 0.0);
                }
            }) / 50.0
        };
        let mut sb_scroll_seq = 0u64;
        let sync_scroll_us = {
            let w = headless.window_mut(swin).expect("w");
            measure_median_batched_us(10, 40, || {
                for _ in 0..20 {
                    sb_scroll_seq += 1;
                    let off = ((sb_scroll_seq * 13) % 800) as f32;
                    manual_sb.sync(w, 200.0, 1000.0, off);
                }
            }) / 20.0
        };

        metrics.push(Metric {
            name: "scrollbar_sync_noop_us",
            median_us: sync_noop_us,
            max_us_redline: 2.0,
        });
        metrics.push(Metric {
            name: "scrollbar_sync_scroll_us",
            median_us: sync_scroll_us,
            max_us_redline: 10.0,
        });
        metrics.push(Metric {
            name: "scrollbar_hover_motion_frame_us",
            median_us: hover_motion_us,
            max_us_redline: 50_000.0,
        });
        headless
            .trim_idle_resources(swin)
            .expect("trim sb idle resources");
    }

    println!(
        "\nPERF_GATE_JSON:{}",
        format_json(backend, &invariants, &metrics)
    );

    if std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_none() {
        for inv in &invariants {
            assert!(
                inv.passed,
                "perf invariant `{}` failed: actual={} limit={}",
                inv.name, inv.actual, inv.limit
            );
        }
        if !cfg!(debug_assertions) {
            for m in &metrics {
                assert!(
                    m.median_us <= m.max_us_redline,
                    "perf redline `{}` failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}

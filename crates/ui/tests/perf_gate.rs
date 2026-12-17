use std::{
    cell::Cell,
    hint::black_box,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use smol_str::SmolStr;
use ui::{
    animation::{Easing, PropertyKind, RepeatMode, TransitionCurve},
    app::{App, Window},
    chart::{BarInstance, ChartContent, ChartLayer, PolylineLayer},
    color::Color,
    controls::{
        feedback::BrandLoader,
        navigation::ScrollArea,
        scrollbar::OverlayScrollbar,
        select::{MultiCombobox, MultiSelect, SelectOption},
    },
    event::{InputKind, KeyCode, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        numeric::NumericText,
        treemap::{
            TREEMAP_GUTTER, TreemapItem, TreemapTone, compute_treemap_layout, fit_treemap_top_k,
        },
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{
        context::UiContext,
        format::format_price,
        icon::{Icon, IconName},
        surface::CanvasRoot,
    },
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    resources::{DecodedImage, ResourceManager},
    style::{Clip, LayoutStyle, ShadowStyle, VisualStyle},
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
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
        .expect("headless window");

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
    #[cfg(target_os = "macos")]
    assert!(
        backend.starts_with("Metal") && !backend.eq_ignore_ascii_case("wgpu"),
        "expected Metal backend on macOS, got `{backend}`"
    );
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
        name: "chart_2000_candles_us",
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

    let treemap_top30_us = {
        let items: Vec<TreemapItem> = (0..30)
            .map(|i| TreemapItem {
                id: SmolStr::from(format!("sym-{i}")),
                title: SmolStr::from(format!("ASSET{i:02}")),
                subtitle: SmolStr::from(if i % 2 == 0 { "+2.45%" } else { "-1.18%" }),
                weight: 1_000_000.0 / ((i as f64) + 1.0).powf(1.35),
                tone: match i % 3 {
                    0 => TreemapTone::Up,
                    1 => TreemapTone::Down,
                    _ => TreemapTone::Flat,
                },
            })
            .collect();
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(640.0), px(420.0));
        let mut scratch = Vec::with_capacity(30);
        let mut fitted = Vec::with_capacity(30);
        fit_treemap_top_k(
            &items,
            bounds,
            TREEMAP_GUTTER,
            30,
            &mut scratch,
            &mut fitted,
        );
        measure_median_batched_us(5, 30, || {
            fit_treemap_top_k(
                &items,
                bounds,
                TREEMAP_GUTTER,
                30,
                &mut scratch,
                &mut fitted,
            );
            black_box(fitted.len());
        })
    };
    metrics.push(Metric {
        name: "treemap_top30_fit_us",
        median_us: treemap_top30_us,
        max_us_redline: 100.0,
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
        #[cfg(any(target_os = "windows", target_os = "macos"))]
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
        #[cfg(any(target_os = "windows", target_os = "macos"))]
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
        #[cfg(target_os = "macos")]
        {
            let arena_reallocs = tel_after_tick
                .upload_arena_reallocs
                .saturating_sub(tel_before_tick.upload_arena_reallocs);
            invariants.push(Invariant {
                name: "steady_state_arena_reallocs",
                actual: arena_reallocs,
                limit: 0,
                passed: arena_reallocs == 0,
            });
            invariants.push(Invariant {
                name: "metal_frame_ring_slots",
                actual: tel_after_tick.command_allocators as u64,
                limit: 3,
                passed: tel_after_tick.command_allocators == 3,
            });
            invariants.push(Invariant {
                name: "metal_max_in_flight_frames",
                actual: tel_after_tick.max_in_flight as u64,
                limit: 3,
                passed: tel_after_tick.max_in_flight <= 3,
            });
        }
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

    {
        let ms_win = headless
            .create_window(
                "perf-multi-select",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("multi-select window");
        let ms_theme = Theme::from_config(ThemeConfig {
            market_scheme: MarketColorScheme::International,
            reduce_motion: true,
        });
        let opts_2k: Vec<SelectOption> = (0..2000)
            .map(|i| {
                SelectOption::new(format!("id-{i}"), format!("Venue #{i:04} Spot/Perp"))
                    .trigger_label(format!("V-{i:04}"))
                    .meta(format!("Tier-{}", i % 7))
            })
            .collect();
        let (mut mc, mut ms) = {
            let w = headless.window_mut(ms_win).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&ms_theme));
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            for i in 0..200 {
                let b = ctx.mount_box(
                    root,
                    LayoutStyle::default().size(px(16.0), px(16.0)),
                    VisualStyle::default(),
                );
                ctx.set_a11y(b, accesskit::Role::Button, format!("sib-{i}"), None);
            }
            let mc_h = MultiCombobox::new(opts_2k.clone(), vec![0, 1])
                .animate_enter(false)
                .mount(&mut ctx, root);
            let ms_h = MultiSelect::new(opts_2k, vec![0, 1])
                .animate_enter(false)
                .mount(&mut ctx, root);
            (mc_h, ms_h)
        };
        let _ = headless.step_window(ms_win, 16.0).expect("ms init");

        {
            let w = headless.window_mut(ms_win).expect("w");
            assert!(mc.open(w, false));
        }
        let _ = headless.step_window(ms_win, 16.0).expect("mc open");

        let (mounted_rows, base_live, search_node, vp_node) = {
            let w = headless.window(ms_win).expect("w");
            let panel = w.top_popup_root().expect("mc panel");
            let scroll_outer = *w.children(panel).last().expect("scroll outer");
            let vp = w.first_child(scroll_outer).expect("vp");
            let items_col = w.first_child(vp).expect("items_col");
            let mut stack = vec![panel];
            let mut sn: Option<NodeId> = None;
            while let Some(n) = stack.pop() {
                if w.editor(n).is_some() {
                    sn = Some(n);
                    break;
                }
                for c in w.children(n) {
                    stack.push(c);
                }
            }
            (
                w.children(items_col).len() as u64,
                w.live_node_count() as u64,
                sn.expect("search node"),
                vp,
            )
        };
        invariants.push(Invariant {
            name: "multi_combobox_2k_mounted_rows",
            actual: mounted_rows,
            limit: 20,
            passed: mounted_rows > 0 && mounted_rows <= 20,
        });

        let mut max_filter_churn = 0u64;
        for q in ["venue", "15", "spot", "zzzz_none", ""] {
            {
                let w = headless.window_mut(ms_win).expect("w");
                w.set_editor_text_undoable(search_node, q, true);
            }
            headless.key_tap(ms_win, KeyCode::ArrowRight, Modifiers::empty());
            let _ = headless.step_window(ms_win, 16.0).expect("filter step");
            let cur_live = headless.window(ms_win).expect("w").live_node_count() as u64;
            max_filter_churn = max_filter_churn.max(cur_live.abs_diff(base_live));
        }
        invariants.push(Invariant {
            name: "multi_combobox_2k_filter_live_node_churn",
            actual: max_filter_churn,
            limit: 0,
            passed: max_filter_churn == 0,
        });

        let mut max_toggle_churn = 0u64;
        for i in 2..22 {
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = mc.toggle(w, i, &ms_theme);
            }
            let _ = headless.step_window(ms_win, 16.0).expect("toggle step");
            let cur_live = headless.window(ms_win).expect("w").live_node_count() as u64;
            max_toggle_churn = max_toggle_churn.max(cur_live.abs_diff(base_live));
        }
        invariants.push(Invariant {
            name: "multi_combobox_2k_toggle_live_node_churn",
            actual: max_toggle_churn,
            limit: 0,
            passed: max_toggle_churn == 0,
        });

        let _ = headless.step_window(ms_win, 16.0).expect("mc settle");
        {
            let w = headless.window_mut(ms_win).expect("w");
            let _ = mc.set_selected(w, vec![0, 1], &ms_theme);
        }
        let _ = headless.step_window(ms_win, 16.0).expect("mc reset");

        let mut filter_toggle = false;
        let filter_2k_us = measure_median_us(2, 15, || {
            filter_toggle = !filter_toggle;
            let q = if filter_toggle { "15" } else { "tier-3" };
            {
                let w = headless.window_mut(ms_win).expect("w");
                w.set_editor_text_undoable(search_node, q, true);
            }
            headless.key_tap(ms_win, KeyCode::ArrowRight, Modifiers::empty());
            let o = headless.step_window(ms_win, 16.0).expect("filter bench");
            black_box(o.render_stats.draw_calls);
        });

        {
            let w = headless.window_mut(ms_win).expect("w");
            w.set_editor_text_undoable(search_node, "", true);
        }
        headless.key_tap(ms_win, KeyCode::ArrowRight, Modifiers::empty());
        let _ = headless.step_window(ms_win, 16.0).expect("restore 2k");

        let toggle_us = measure_median_us(2, 15, || {
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = mc.toggle(w, 2, &ms_theme);
            }
            let o = headless.step_window(ms_win, 16.0).expect("toggle bench");
            black_box(o.render_stats.draw_calls);
        });

        let mut scroll_y = 0.0f32;
        let scroll_step_us = measure_median_us(2, 15, || {
            scroll_y = if scroll_y < 1500.0 {
                scroll_y + 300.0
            } else {
                0.0
            };
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = w.set_scroll_offset(vp_node, LogicalPoint::new(px(0.0), px(scroll_y)));
            }
            let o = headless.step_window(ms_win, 16.0).expect("scroll bench");
            black_box(o.render_stats.draw_calls);
        });

        {
            let w = headless.window_mut(ms_win).expect("w");
            let _ = mc.close(w);
        }
        let _ = headless.step_window(ms_win, 16.0).expect("mc close");

        let (warm_cnt, sample_cnt) = if cfg!(debug_assertions) {
            (1usize, 3usize)
        } else {
            (2usize, 15usize)
        };
        for _ in 0..warm_cnt {
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = mc.open(w, false);
            }
            let _ = headless.step_window(ms_win, 16.0).expect("open warm");
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = mc.close(w);
            }
            let _ = headless.step_window(ms_win, 16.0).expect("close warm");
        }
        let mut open_samples = Vec::with_capacity(sample_cnt);
        for _ in 0..sample_cnt {
            let t0 = Instant::now();
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = mc.open(w, false);
            }
            let o = headless.step_window(ms_win, 16.0).expect("open bench");
            open_samples.push(t0.elapsed());
            black_box(o.render_stats.draw_calls);
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = mc.close(w);
            }
            let _ = headless.step_window(ms_win, 16.0).expect("close bench");
        }
        open_samples.sort();
        let open_2k_us = open_samples[open_samples.len() / 2].as_secs_f64() * 1_000_000.0;

        {
            let w = headless.window_mut(ms_win).expect("w");
            let _ = ms.set_selected(w, vec![0, 1, 2], &ms_theme);
        }
        let _ = headless.step_window(ms_win, 16.0).expect("ms settle 1");
        let _ = headless.step_window(ms_win, 16.0).expect("ms settle 2");
        let noop_changed = {
            let w = headless.window_mut(ms_win).expect("w");
            ms.set_selected(w, vec![2, 0, 2, 1], &ms_theme)
        };
        let noop_out = headless.step_window(ms_win, 16.0).expect("ms noop step");
        let noop_non_idle = u64::from(noop_changed || !noop_out.idle);
        invariants.push(Invariant {
            name: "multi_select_noop_set_selected_idle",
            actual: noop_non_idle,
            limit: 0,
            passed: noop_non_idle == 0,
        });

        {
            let w = headless.window_mut(ms_win).expect("w");
            assert!(ms.open(w, false));
        }
        let _ = headless.step_window(ms_win, 16.0).expect("ms open");
        let mut toggle_layout_runs = 0u64;
        for idx in 3..8 {
            {
                let w = headless.window_mut(ms_win).expect("w");
                assert!(ms.toggle(w, idx, &ms_theme));
            }
            let o = headless.step_window(ms_win, 16.0).expect("ms toggle");
            if o.did_layout {
                toggle_layout_runs += 1;
            }
        }
        invariants.push(Invariant {
            name: "multi_select_toggle_layout_runs",
            actual: toggle_layout_runs,
            limit: 0,
            passed: toggle_layout_runs == 0,
        });

        headless.activate_a11y(ms_win);
        let _ = headless.take_a11y_update(ms_win);
        {
            let w = headless.window_mut(ms_win).expect("w");
            assert!(ms.toggle(w, 9, &ms_theme));
        }
        let a11y_dirty_nodes = headless
            .take_a11y_update(ms_win)
            .map_or(0, |u| u.nodes.len() as u64);
        invariants.push(Invariant {
            name: "multi_select_toggle_a11y_dirty_nodes",
            actual: a11y_dirty_nodes,
            limit: 4,
            passed: (1..=4).contains(&a11y_dirty_nodes),
        });
        headless.deactivate_a11y(ms_win);
        {
            let w = headless.window_mut(ms_win).expect("w");
            let _ = ms.close(w);
        }

        metrics.push(Metric {
            name: "multi_combobox_2k_open_us",
            median_us: open_2k_us,
            max_us_redline: 25_000.0,
        });
        metrics.push(Metric {
            name: "multi_combobox_2k_filter_2k_us",
            median_us: filter_2k_us,
            max_us_redline: 15_000.0,
        });
        metrics.push(Metric {
            name: "multi_combobox_2k_toggle_us",
            median_us: toggle_us,
            max_us_redline: 10_000.0,
        });
        metrics.push(Metric {
            name: "multi_combobox_2k_scroll_step_us",
            median_us: scroll_step_us,
            max_us_redline: 10_000.0,
        });

        headless
            .trim_idle_resources(ms_win)
            .expect("trim ms resources");
    }

    {
        let bl_win = headless
            .create_window(
                "perf-brand-loader-1080p",
                LogicalSize::new(px(1920.0), px(1080.0)),
                ScaleFactor::ONE,
            )
            .expect("brand loader 1080p window");
        let holder = {
            let w = headless.window_mut(bl_win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            let holder = ctx.mount_box(
                root,
                LayoutStyle::default().column().gap(px(0.0), px(12.0)),
                VisualStyle::default(),
            );
            BrandLoader::new(px(36.0)).mount(&mut ctx, holder);
            let row = ctx.mount_box(
                holder,
                LayoutStyle::default().row().gap(px(12.0), px(0.0)),
                VisualStyle::default(),
            );
            for _ in 0..8 {
                BrandLoader::new(px(24.0)).mount(&mut ctx, row);
            }
            holder
        };

        let init_out = headless.step_window(bl_win, 16.0).expect("bl init");
        let instanced_draw_calls = init_out.render_stats.draw_calls as u64;
        invariants.push(Invariant {
            name: "brand_loader_instanced_draw_calls",
            actual: instanced_draw_calls,
            limit: 4,
            passed: instanced_draw_calls > 0 && instanced_draw_calls <= 4,
        });

        let _ = headless.step_window(bl_win, 16.0).expect("bl prime");
        let rebuilds_before = headless.batch_rebuilds(bl_win);
        #[cfg(target_os = "windows")]
        let tel_before = headless.gpu_telemetry(bl_win).unwrap_or_default();
        let mut bl_layout_runs = 0u64;
        let mut bl_paint_runs = 0u64;
        let bl_motion_us = measure_median_us(3, 25, || {
            let o = headless.step_window(bl_win, 16.0).expect("bl motion step");
            if o.did_layout {
                bl_layout_runs += 1;
            }
            if o.did_paint {
                bl_paint_runs += 1;
            }
            black_box(o.motion_only_update);
        });
        #[cfg(target_os = "windows")]
        let tel_after = headless.gpu_telemetry(bl_win).unwrap_or_default();
        let rebuilds_delta = headless.batch_rebuilds(bl_win) - rebuilds_before;
        invariants.push(Invariant {
            name: "brand_loader_motion_batch_rebuilds",
            actual: rebuilds_delta,
            limit: 0,
            passed: rebuilds_delta == 0,
        });
        invariants.push(Invariant {
            name: "brand_loader_motion_layout_runs",
            actual: bl_layout_runs,
            limit: 0,
            passed: bl_layout_runs == 0,
        });
        invariants.push(Invariant {
            name: "brand_loader_motion_paint_runs",
            actual: bl_paint_runs,
            limit: 0,
            passed: bl_paint_runs == 0,
        });
        #[cfg(target_os = "windows")]
        {
            let partial_delta = tel_after
                .partial_scissor_frames
                .saturating_sub(tel_before.partial_scissor_frames);
            let allocs_delta = tel_after
                .gpu_alloc_count
                .saturating_sub(tel_before.gpu_alloc_count);
            invariants.push(Invariant {
                name: "brand_loader_d3d12_partial_scissor_active",
                actual: partial_delta,
                limit: 1,
                passed: partial_delta >= 1,
            });
            invariants.push(Invariant {
                name: "brand_loader_d3d12_steady_gpu_allocs",
                actual: allocs_delta,
                limit: 0,
                passed: allocs_delta == 0,
            });
        }
        metrics.push(Metric {
            name: "brand_loader_motion_step_1080p_us",
            median_us: bl_motion_us,
            max_us_redline: 20_000.0,
        });

        {
            let w = headless.window_mut(bl_win).expect("w");
            let _ = w.set_layout_style(holder, LayoutStyle::default().display_none());
        }
        let _ = headless.step_window(bl_win, 16.0).expect("bl hide settle");
        let mut hidden_non_idle = 0u64;
        for _ in 0..5 {
            let o = headless.step_window(bl_win, 16.0).expect("bl hidden frame");
            if !o.idle {
                hidden_non_idle += 1;
            }
        }
        invariants.push(Invariant {
            name: "brand_loader_hidden_non_idle",
            actual: hidden_non_idle,
            limit: 0,
            passed: hidden_non_idle == 0,
        });

        {
            let w = headless.window_mut(bl_win).expect("w");
            let _ = w.set_layout_style(
                holder,
                LayoutStyle::default().column().gap(px(0.0), px(12.0)),
            );
        }
        let _ = headless.step_window(bl_win, 16.0).expect("bl restore");
        headless
            .window_mut(bl_win)
            .expect("w")
            .set_reduce_motion(true);
        let _ = headless.step_window(bl_win, 16.0).expect("bl rm settle");
        let mut rm_non_idle = 0u64;
        for _ in 0..5 {
            let o = headless.step_window(bl_win, 16.0).expect("bl rm frame");
            if !o.idle {
                rm_non_idle += 1;
            }
        }
        invariants.push(Invariant {
            name: "brand_loader_reduce_motion_non_idle",
            actual: rm_non_idle,
            limit: 0,
            passed: rm_non_idle == 0,
        });

        headless
            .trim_idle_resources(bl_win)
            .expect("trim bl resources");
    }

    {
        let mut startup_headless = HeadlessApp::new(HeadlessBackend::Auto);
        let start_win = startup_headless
            .create_window(
                "perf-startup-first-frame",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("startup gate window");
        let layout_passes = Rc::new(Cell::new(0u64));
        {
            let w = startup_headless.window_mut(start_win).expect("w");
            let mut ctx = UiContext::new(w, Theme::dark());
            let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
            let lp = Rc::clone(&layout_passes);
            ctx.window.on_layout_change(root, move |_, _| {
                lp.set(lp.get() + 1);
            });
            let icon_row = ctx.mount_box(
                root,
                LayoutStyle::default().row().gap(px(4.0), px(0.0)),
                VisualStyle::default(),
            );
            for &name in IconName::ALL.iter().take(30) {
                let _ = Icon::new(name).size(px(16.0)).mount(&mut ctx, icon_row);
            }
            let _ = ctx.mount_text(
                root,
                "BTC-USDT 98,432.50 永续合约 启动首帧门禁",
                TextRole::ControlLabel,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        }
        #[cfg(target_os = "windows")]
        let tel_before = startup_headless
            .gpu_telemetry(start_win)
            .unwrap_or_default();
        let first_out = startup_headless
            .step_window(start_win, 16.0)
            .expect("startup first frame");
        #[cfg(target_os = "windows")]
        let tel_after = startup_headless
            .gpu_telemetry(start_win)
            .unwrap_or_default();

        let first_atlas_bytes = first_out.render_stats.atlas_upload_bytes;
        invariants.push(Invariant {
            name: "first_frame_glyph_atlas_upload_bytes",
            actual: first_atlas_bytes,
            limit: 524_288,
            passed: first_atlas_bytes > 0 && first_atlas_bytes <= 524_288,
        });
        let icon_draw_calls = first_out.render_stats.draw_calls as u64;
        invariants.push(Invariant {
            name: "first_frame_icon_30_draw_calls",
            actual: icon_draw_calls,
            limit: 6,
            passed: icon_draw_calls > 0 && icon_draw_calls <= 6,
        });
        let passes = layout_passes.get();
        invariants.push(Invariant {
            name: "first_frame_layout_passes",
            actual: passes,
            limit: 1,
            passed: passes == 1,
        });
        #[cfg(target_os = "windows")]
        {
            invariants.push(Invariant {
                name: "first_frame_upload_arena_reallocs",
                actual: tel_after.upload_arena_reallocs,
                limit: 0,
                passed: tel_after.upload_arena_reallocs == 0,
            });
            let icon_allocs = tel_after
                .gpu_alloc_count
                .saturating_sub(tel_before.gpu_alloc_count);
            invariants.push(Invariant {
                name: "first_frame_icon_30_gpu_allocs",
                actual: icon_allocs,
                limit: 4,
                passed: icon_allocs <= 4,
            });
            let vram_mib = tel_after.committed_gpu_bytes.div_ceil(1024 * 1024);
            invariants.push(Invariant {
                name: "d3d12_startup_committed_vram_mib",
                actual: vram_mib,
                limit: 96,
                passed: vram_mib <= 96,
            });
        }

        #[cfg(any(target_os = "windows", target_os = "macos"))]
        let mut system_scan_count = 0u64;
        let font_first_shape_us = measure_median_us(1, 15, || {
            let mut shaper = ui::text::shaper::TextShaper::new();
            let style = ui::text::shaper::TextStyle::default();
            let shaped = shaper.shape("BTC-USDT 98,432.50 永续合约", &[], &style, None);
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            if shaper.system_fonts_loaded() {
                system_scan_count += 1;
            }
            black_box(shaped.width);
        });
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        invariants.push(Invariant {
            name: "font_targeted_init_skips_system_scan",
            actual: system_scan_count,
            limit: 0,
            passed: system_scan_count == 0,
        });
        metrics.push(Metric {
            name: "font_targeted_first_shape_us",
            median_us: font_first_shape_us,
            max_us_redline: 5_000.0,
        });

        #[cfg(target_os = "windows")]
        {
            let pso_load_us =
                ui::headless::bench_pso_library_load_all_9_us(if cfg!(debug_assertions) {
                    3
                } else {
                    9
                });
            metrics.push(Metric {
                name: "pso_library_load_all_9_us",
                median_us: pso_load_us,
                max_us_redline: 15_000.0,
            });

            let wm_size_us =
                ui::headless::bench_modal_wm_size_nonblocking_us(if cfg!(debug_assertions) {
                    5
                } else {
                    40
                });
            metrics.push(Metric {
                name: "modal_wm_size_nonblocking_us",
                median_us: wm_size_us,
                max_us_redline: 500.0,
            });
        }

        #[cfg(target_os = "macos")]
        {
            invariants.push(Invariant {
                name: "steady_state_full_atlas_uploads",
                actual: steady_atlas_upload,
                limit: 0,
                passed: steady_atlas_upload == 0,
            });
            let static_bd_passes = ui::headless::measure_metal_static_backdrop_kawase_passes();
            invariants.push(Invariant {
                name: "static_backdrop_kawase_passes",
                actual: static_bd_passes,
                limit: 0,
                passed: static_bd_passes == 0,
            });

            let warm_archive_us =
                ui::headless::bench_metal_warm_binary_archive_init_us(if cfg!(debug_assertions) {
                    2
                } else {
                    7
                });
            metrics.push(Metric {
                name: "metal_warm_binary_archive_init_us",
                median_us: warm_archive_us,
                max_us_redline: 50_000.0,
            });

            let first_readback_us =
                ui::headless::bench_metal_first_frame_with_readback_us(if cfg!(debug_assertions) {
                    2
                } else {
                    7
                });
            metrics.push(Metric {
                name: "metal_first_frame_with_readback_us",
                median_us: first_readback_us,
                max_us_redline: 100_000.0,
            });

            let mac_fonts_us =
                ui::headless::bench_mac_fonts_targeted_load_us(if cfg!(debug_assertions) {
                    2
                } else {
                    9
                });
            metrics.push(Metric {
                name: "mac_fonts_targeted_load_us",
                median_us: mac_fonts_us,
                max_us_redline: 50_000.0,
            });

            let cards_win = startup_headless
                .create_window(
                    "perf-1000-cards-metal",
                    LogicalSize::new(px(1440.0), px(900.0)),
                    ScaleFactor::new(2.0),
                )
                .expect("1000 cards win");
            let motion_card = {
                let w = startup_headless.window_mut(cards_win).expect("w");
                let mut ctx = UiContext::new(w, Theme::dark());
                let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
                let mut first = root;
                for r in 0..40 {
                    let row = ctx.mount_box(
                        root,
                        LayoutStyle::default()
                            .row()
                            .width(px(1400.0))
                            .height(px(20.0)),
                        VisualStyle::default(),
                    );
                    for c in 0..25 {
                        let card = ctx.mount_box(
                            row,
                            LayoutStyle::default().width(px(52.0)).height(px(18.0)),
                            VisualStyle::default()
                                .with_background(Color::hex(0x1C2331))
                                .with_radius(px(4.0))
                                .with_border(px(1.0), Color::hex(0x2D3748))
                                .with_shadow(ShadowStyle {
                                    offset: LogicalPoint::new(px(0.0), px(2.0)),
                                    blur: px(4.0),
                                    spread: px(0.0),
                                    color: Color::rgba8(0, 0, 0, 96),
                                }),
                        );
                        if r == 0 && c == 0 {
                            first = card;
                        }
                    }
                }
                first
            };
            let _ = startup_headless
                .step_window(cards_win, 16.0)
                .expect("1000 cards init");
            let cards_frame_us = measure_median_us(2, 15, || {
                startup_headless
                    .window_mut(cards_win)
                    .expect("w")
                    .mark_scene_dirty();
                let o = startup_headless
                    .step_window(cards_win, 16.0)
                    .expect("1000 cards frame");
                black_box(o.render_stats.draw_calls);
            });
            metrics.push(Metric {
                name: "ui_1000_cards_metal_frame_us",
                median_us: cards_frame_us,
                max_us_redline: 80_000.0,
            });

            {
                let w = startup_headless.window_mut(cards_win).expect("w");
                w.animate_scalar(
                    Some(motion_card),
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
            let _ = startup_headless
                .step_window(cards_win, 16.0)
                .expect("1000 cards motion prime");
            let ui_motion_us = measure_median_us(3, 25, || {
                let o = startup_headless
                    .step_window(cards_win, 16.0)
                    .expect("1000 cards motion");
                black_box(o.motion_only_update);
            });
            metrics.push(Metric {
                name: "ui_motion_only_frame_us",
                median_us: ui_motion_us,
                max_us_redline: 25_000.0,
            });
            startup_headless
                .trim_idle_resources(cards_win)
                .expect("trim cards");

            let bd_win = startup_headless
                .create_window(
                    "perf-backdrop-blur-metal",
                    LogicalSize::new(px(1280.0), px(720.0)),
                    ScaleFactor::new(2.0),
                )
                .expect("bd win");
            let bd_bg = {
                let w = startup_headless.window_mut(bd_win).expect("w");
                let mut ctx = UiContext::new(w, Theme::dark());
                let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
                let bg = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(0.0), px(0.0))
                        .size(px(1280.0), px(720.0)),
                    VisualStyle::default().with_background(Color::hex(0x161B26)),
                );
                let _ = ctx.mount_box(
                    root,
                    LayoutStyle::default()
                        .absolute()
                        .inset_xy(px(64.0), px(64.0))
                        .size(px(480.0), px(320.0)),
                    VisualStyle::default()
                        .with_background(Color::rgba8(34, 34, 42, 200))
                        .with_radius(px(8.0))
                        .with_backdrop_blur(px(12.0)),
                );
                bg
            };
            let _ = startup_headless.step_window(bd_win, 16.0).expect("bd init");
            let mut bd_seq = 0u8;
            let bd_frame_us = measure_median_us(2, 15, || {
                bd_seq = bd_seq.wrapping_add(1);
                let w = startup_headless.window_mut(bd_win).expect("w");
                let _ = w.set_visual_style(
                    bd_bg,
                    VisualStyle::default().with_background(Color::rgba8(
                        20 + (bd_seq % 40),
                        28,
                        40,
                        255,
                    )),
                );
                let o = startup_headless.step_window(bd_win, 16.0).expect("bd step");
                black_box(o.render_stats.draw_calls);
            });
            metrics.push(Metric {
                name: "ui_backdrop_blur_metal_frame_us",
                median_us: bd_frame_us,
                max_us_redline: 50_000.0,
            });
            startup_headless
                .trim_idle_resources(bd_win)
                .expect("trim bd");

            let dense_win = startup_headless
                .create_window(
                    "perf-chart-dense-metal",
                    LogicalSize::new(px(1280.0), px(720.0)),
                    ScaleFactor::ONE,
                )
                .expect("dense chart win");
            {
                let w = startup_headless.window_mut(dense_win).expect("w");
                let mut ctx = UiContext::new(w, Theme::dark());
                let root = ctx.root();
                let mut content = ChartContent::default();
                let mut bars = Vec::with_capacity(2500);
                let mut pts = Vec::with_capacity(1500);
                for i in 0..2500 {
                    let x = (i as f32) * 0.5;
                    let h = 40.0 + ((i * 19) % 180) as f32;
                    let col = if i % 2 == 0 {
                        Color::hex(0x2EA043)
                    } else {
                        Color::hex(0xF85149)
                    };
                    bars.push(BarInstance::candle(
                        x,
                        3.5,
                        300.0 - h * 0.4,
                        300.0 + h * 0.4,
                        300.0 - h * 0.6,
                        300.0 + h * 0.6,
                        col,
                    ));
                    if i < 1500 {
                        pts.push(LogicalPoint::new(
                            px(x * 1.5),
                            px(320.0 + (i as f32 * 0.04).sin() * 120.0),
                        ));
                    }
                }
                content.layers.push(ChartLayer::Bars(bars));
                content.layers.push(ChartLayer::Polyline(
                    PolylineLayer::new(pts, px(1.5), Color::hex(0x58A6FF)).with_glow(6.0, 0.35),
                ));
                content
                    .layers
                    .push(ChartLayer::ActiveGlow(ui::chart::ActiveBarGlow {
                        shape: ui::chart::ActiveBarGlowShape::SolidCandle {
                            x_center: 1200.0,
                            body_width: 4.0,
                            open_y: 260.0,
                            close_y: 340.0,
                            wick_width: 1.5,
                            wick_top: 230.0,
                            wick_bottom: 370.0,
                        },
                        color: Color::hex(0x2EA043),
                        inner_sigma: 2.0,
                        outer_sigma: 8.0,
                        inner_alpha: 0.45,
                        outer_alpha: 0.25,
                    }));
                ctx.mount_chart(
                    root,
                    content,
                    LayoutStyle::default().width(px(1200.0)).height(px(640.0)),
                );
            }
            let init_dense = startup_headless
                .step_window(dense_win, 16.0)
                .expect("dense init");
            assert!(init_dense.render_stats.chart_triangles >= 5_000);
            let dense_chart_us = measure_median_us(2, 15, || {
                startup_headless
                    .window_mut(dense_win)
                    .expect("w")
                    .mark_scene_dirty();
                let o = startup_headless
                    .step_window(dense_win, 16.0)
                    .expect("dense step");
                black_box(o.render_stats.chart_triangles);
            });
            metrics.push(Metric {
                name: "chart_dense_metal_frame_us",
                median_us: dense_chart_us,
                max_us_redline: 100_000.0,
            });
            startup_headless
                .trim_idle_resources(dense_win)
                .expect("trim dense");
        }

        startup_headless
            .trim_idle_resources(start_win)
            .expect("trim startup win");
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

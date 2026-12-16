use std::{cell::Cell, hint::black_box, rc::Rc, sync::Arc};

use criterion::{Criterion, criterion_group, criterion_main};
use smol_str::SmolStr;
use ui::{
    animation::{AnalyticSpring, Easing, PropertyKind, RepeatMode, SpringConfig, TransitionCurve},
    app::{App, Window},
    chart::{BarInstance, ChartContent, ChartLayer, PolylineLayer},
    color::{Color, linear_to_srgb_u8, srgb_f32_to_linear, srgb_u8_to_linear},
    controls::{
        feedback::BrandLoader,
        select::{MultiCombobox, MultiSelect, SelectOption},
    },
    event::{KeyCode, Modifiers},
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        numeric::NumericText,
        treemap::{
            TREEMAP_GUTTER, TreemapItem, TreemapTone, compute_treemap_layout, fit_treemap_top_k,
        },
    },
    headless::{HeadlessApp, HeadlessBackend},
    interaction::{EventPhase, Propagation},
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_price, format_signed_delta},
        surface::CanvasRoot,
    },
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    style::{Clip, LayoutStyle, VisualStyle},
    text::{
        edit::TextBuffer,
        shaper::{TextShaper, TextStyle, TextWrap},
    },
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};

fn make_window() -> Window {
    let mut app = App::new();
    let id = app.create_window(
        "bench",
        LogicalSize::new(px(1280.0), px(720.0)),
        ScaleFactor::ONE,
    );
    Window::new(
        id,
        "bench",
        LogicalSize::new(px(1280.0), px(720.0)),
        ScaleFactor::ONE,
    )
}

fn bench_reactive(c: &mut Criterion) {
    let mut g = c.benchmark_group("reactive");
    let mut win = make_window();

    {
        let mut rt = ReactiveRuntime::new();
        let sig = rt.create_signal(0usize);
        let acc = Rc::new(Cell::new(0usize));
        let a = Rc::clone(&acc);
        rt.create_effect(&mut win, None, move |rt, _| {
            a.set(*rt.read(sig).expect("sig"));
        });
        let mut i = 0usize;
        g.bench_function("signal_write_flush_1_effect", |b| {
            b.iter(|| {
                i = i.wrapping_add(1);
                rt.write(sig, black_box(i));
                rt.flush(&mut win);
            });
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let sig = rt.create_signal(0usize);
        let acc = Rc::new(Cell::new(0usize));
        for _ in 0..100 {
            let a = Rc::clone(&acc);
            rt.create_effect(&mut win, None, move |rt, _| {
                a.set(a.get().wrapping_add(*rt.read(sig).expect("sig")));
            });
        }
        let mut i = 0usize;
        g.bench_function("signal_fanout_100_effects", |b| {
            b.iter(|| {
                i = i.wrapping_add(1);
                rt.write(sig, black_box(i));
                rt.flush(&mut win);
            });
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let sigs: Vec<_> = (0..100).map(|i| rt.create_signal(i)).collect();
        let s_clone = sigs.clone();
        let acc = Rc::new(Cell::new(0usize));
        let a = Rc::clone(&acc);
        rt.create_effect(&mut win, None, move |rt, _| {
            let mut sum = 0usize;
            for &s in &s_clone {
                sum += *rt.read(s).expect("sig");
            }
            a.set(sum);
        });
        let mut i = 0usize;
        g.bench_function("diamond_100_signals_batch_dedup", |b| {
            b.iter(|| {
                i = i.wrapping_add(1);
                let base = black_box(i);
                rt.batch_flush(&mut win, |rt| {
                    for (k, &s) in sigs.iter().enumerate() {
                        rt.write(s, base + k);
                    }
                });
            });
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let sig = rt.create_signal(0.0f32);
        let txt = rt.create_signal(SmolStr::new_static("BTC"));
        let tx = rt.tx();
        let acc = Rc::new(Cell::new(0.0f32));
        let a = Rc::clone(&acc);
        rt.create_effect(&mut win, None, move |rt, _| {
            let v = *rt.read(sig).expect("sig");
            let _ = rt.read(txt).expect("txt");
            a.set(v);
        });
        let mut i = 0u32;
        g.bench_function("reactive_tx_scalar_write_flush", |b| {
            b.iter(|| {
                i = i.wrapping_add(1);
                tx.write(sig, black_box(i as f32));
                rt.flush(&mut win);
            });
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let cond = rt.create_signal(true);
        let s1 = rt.create_signal(1usize);
        let s2 = rt.create_signal(2usize);
        let acc = Rc::new(Cell::new(0usize));
        let a = Rc::clone(&acc);
        rt.create_effect(&mut win, None, move |rt, _| {
            let v = if *rt.read(cond).expect("cond") {
                *rt.read(s1).expect("s1")
            } else {
                *rt.read(s2).expect("s2")
            };
            a.set(v);
        });
        let mut i = 0usize;
        g.bench_function("dynamic_branch_relink_toggle", |b| {
            b.iter(|| {
                i = i.wrapping_add(1);
                rt.write(cond, (i & 1) == 0);
                rt.flush(&mut win);
            });
        });
        black_box(acc.get());
    }

    {
        let mut rt = ReactiveRuntime::new();
        let mut i = 0usize;
        g.bench_function("scope_create_100_effects_and_dispose", |b| {
            b.iter(|| {
                i = i.wrapping_add(1);
                let sc = rt.create_scope(None);
                let sig = rt.create_signal_scoped(i, Some(sc));
                for _ in 0..100 {
                    rt.create_effect(&mut win, Some(sc), move |rt, _| {
                        black_box(*rt.read(sig).expect("sig"));
                    });
                }
                rt.dispose_scope(sc);
            });
        });
    }

    g.finish();
}

fn bench_layout_and_scene(c: &mut Criterion) {
    let mut g = c.benchmark_group("layout_and_scene");

    {
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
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
                    TextRole::ControlLabel,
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
                TextRole::ControlLabel,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            )
        };
        let _ = headless.step_window(win, 16.0).expect("init");
        let mut counter = 0u64;
        g.bench_function("incremental_layout_600_nodes", |b| {
            b.iter(|| {
                counter += 1;
                let w = headless.window_mut(win).expect("w");
                let label = format!("{:.2}", 98400.0 + (counter % 97) as f64 * 0.25);
                let _ = w.set_text(leaf, label);
                let out = headless.step_window(win, 16.0).expect("step");
                black_box(out);
            });
        });
    }

    {
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win = headless
            .create_window(
                "bench-motion-only",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        let anim_node = {
            let w = headless.window_mut(win).expect("w");
            let root = w.root();
            let row_ls = LayoutStyle::default()
                .row()
                .height(px(20.0))
                .width(px(1200.0));
            let cell_ls = LayoutStyle::default().width(px(100.0)).height(px(18.0));
            let vs = VisualStyle::default().with_background(Color::hex(0x181C24));
            let mut target = root;
            for r in 0..80 {
                let row = w.create_box(root, row_ls.clone(), vs.clone()).expect("row");
                for c in 0..10 {
                    let cell = w
                        .create_box(row, cell_ls.clone(), vs.clone())
                        .expect("cell");
                    if r == 0 && c == 0 {
                        target = cell;
                    }
                }
            }
            w.animate_scalar(
                Some(target),
                PropertyKind::Opacity,
                0.2,
                1.0,
                TransitionCurve::Timed {
                    duration_s: 100.0,
                    easing: Easing::Linear,
                    repeat: RepeatMode::Infinite,
                },
                0.0,
            );
            target
        };
        let _ = headless.step_window(win, 16.0).expect("init");
        g.bench_function("motion_only_step_800_nodes", |b| {
            b.iter(|| {
                let out = headless.step_window(win, 16.0).expect("step");
                black_box((out.motion_only_update, anim_node));
            });
        });
    }

    {
        g.bench_function("remove_100_interactive_rows", |b| {
            b.iter(|| {
                let mut app = App::new();
                let win = app.create_window(
                    "bench-rm",
                    LogicalSize::new(px(800.0), px(600.0)),
                    ScaleFactor::ONE,
                );
                let w = app.window_mut(win).expect("w");
                let root = w.root();
                let ls = LayoutStyle::default().height(px(24.0));
                let vs = VisualStyle::default();
                let mut rows = Vec::with_capacity(500);
                for _ in 0..500 {
                    let row = w.create_box(root, ls.clone(), vs.clone()).expect("row");
                    w.on_event(row, EventPhase::Target, |_, _| Propagation::Continue);
                    rows.push(row);
                }
                for row in rows.into_iter().take(100) {
                    w.remove_node(row);
                }
                black_box(w.children(root).len());
            });
        });
    }

    {
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win = headless
            .create_window(
                "bench-a11y",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        let target = {
            let w = headless.window_mut(win).expect("w");
            let root = w.root();
            let ls = LayoutStyle::default().width(px(80.0)).height(px(16.0));
            let vs = VisualStyle::default();
            let mut last = root;
            for i in 0..800 {
                let n = w.create_box(root, ls.clone(), vs.clone()).expect("node");
                w.set_a11y(n, accesskit::Role::Button, format!("item-{i}"), None);
                last = n;
            }
            last
        };
        headless.activate_a11y(win);
        let _ = headless.step_window(win, 16.0).expect("init");
        let _ = headless.take_a11y_update(win);
        let mut seq = 0u64;
        g.bench_function("a11y_incremental_1_of_800", |b| {
            b.iter(|| {
                seq += 1;
                let w = headless.window_mut(win).expect("w");
                w.set_a11y_value(target, Some(SmolStr::from(format!("{seq}"))));
                let upd = headless.take_a11y_update(win);
                black_box(upd.map(|u| u.nodes.len()));
            });
        });
    }

    g.finish();
}

fn bench_text_and_animation(c: &mut Criterion) {
    let mut g = c.benchmark_group("text_and_animation");

    let cfgs = [
        SpringConfig::SNAPPY,
        SpringConfig::GENTLE,
        SpringConfig::BOUNCY,
        SpringConfig::new(200.0, 2.0, 1.0),
    ];
    g.bench_function("spring_create_1000", |b| {
        b.iter(|| {
            let mut acc = 0.0f64;
            for i in 0..1000 {
                let s = AnalyticSpring::new(cfgs[i % cfgs.len()], 0.0, 1.0, (i as f64) * 0.01);
                acc += s.settle_duration();
            }
            black_box(acc);
        });
    });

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
    g.bench_function("parley_shape_long_line_2000", |b| {
        b.iter(|| {
            seq += 1;
            let mut s = long_text.clone();
            s.push_str(&(seq % 1000).to_string());
            let shaped = shaper.shape(&s, &[], &style, None);
            black_box(shaped.width);
        });
    });

    let mut seed = String::with_capacity(32768);
    for i in 0..1024 {
        seed.push_str(&format!("line {i:04}: BTC/USDT 98432.50 中文测试\n"));
    }
    let mut buf = TextBuffer::from_text(&seed);
    g.bench_function("text_buffer_32kb_ops", |b| {
        b.iter(|| {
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
    });

    g.bench_function("srgb_linear_roundtrip_1m", |b| {
        b.iter(|| {
            let mut acc = 0u32;
            for i in 0..1_000_000u32 {
                let lin = srgb_u8_to_linear((i & 255) as u8);
                acc = acc.wrapping_add(u32::from(linear_to_srgb_u8(lin)));
            }
            black_box(acc);
        });
    });

    g.bench_function("srgb_f32_to_linear_1m", |b| {
        b.iter(|| {
            let mut acc = 0.0f32;
            for i in 0..1_000_000u32 {
                acc += srgb_f32_to_linear((i & 1023) as f32 * (1.0 / 1023.0));
            }
            black_box(acc);
        });
    });

    g.bench_function("color_to_premul_linear_1m", |b| {
        let palette = [
            Color::hex(0x46C98E).with_opacity(0.85),
            Color::hex(0xEF6E78).with_opacity(0.65),
            Color::hex(0xDDD6C7).with_opacity(0.34),
            Color::hex(0x18181C),
        ];
        b.iter(|| {
            let mut acc = 0.0f32;
            for i in 0..1_000_000usize {
                let p = black_box(palette[i & 3]).to_premul_linear();
                acc += p[0] + p[1] + p[2] + p[3];
            }
            black_box(acc);
        });
    });

    g.bench_function("color_lerp_1m", |b| {
        let a = Color::hex(0x46C98E).with_opacity(0.28);
        let b_col = Color::hex(0xEF6E78).with_opacity(0.72);
        b.iter(|| {
            let mut acc = 0.0f32;
            for i in 0..1_000_000u32 {
                let t = (i & 255) as f32 * (1.0 / 255.0);
                let c = black_box(a).lerp(black_box(b_col), t).to_premul_linear();
                acc += c[0] + c[3];
            }
            black_box(acc);
        });
    });

    g.finish();
}

fn bench_render_and_finance(c: &mut Criterion) {
    let mut g = c.benchmark_group("render_and_finance");

    {
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
        let win = headless
            .create_window(
                "bench-chart",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        {
            let w = headless.window_mut(win).expect("w");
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
        let _ = headless.step_window(win, 16.0).expect("init");
        g.bench_function("chart_2000_candles_wgpu_repaint", |b| {
            b.iter(|| {
                headless.window_mut(win).expect("w").mark_scene_dirty();
                let out = headless.step_window(win, 16.0).expect("step");
                black_box(out.render_stats.chart_triangles);
            });
        });
    }

    {
        let mut weights = Vec::with_capacity(4000);
        for i in 0..4000 {
            weights.push(1_000_000.0 / ((i as f64) + 1.0).powf(2.2));
        }
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(1200.0), px(800.0));
        g.bench_function("treemap_4000_power_law", |b| {
            b.iter(|| {
                let rects = compute_treemap_layout(&weights, bounds, 1.0);
                black_box(rects.len());
            });
        });
    }

    {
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
        g.bench_function("treemap_top30_fit", |b| {
            b.iter(|| {
                fit_treemap_top_k(
                    &items,
                    bounds,
                    TREEMAP_GUTTER,
                    30,
                    &mut scratch,
                    &mut fitted,
                );
                black_box(fitted.len());
            });
        });
    }

    g.bench_function("format_price_10k", |b| {
        b.iter(|| {
            let mut acc = 0usize;
            for i in 0..10_000u64 {
                let v = 98_432.125 + (i as f64) * 0.01;
                acc += format_price(v, 2).len();
                acc += format_compact_volume(v * 1234.5).len();
                acc += format_signed_delta((i as f64) - 5000.0, 2).len();
            }
            black_box(acc);
        });
    });

    {
        let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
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
        let mut model = DataGridModel::uniform(50_000, theme.chrome.row_height, px(840.0));
        model.scroll_to(px(500_000.0));
        g.bench_function("data_grid_virtual_mount_50k", |b| {
            b.iter(|| {
                let w = headless.window_mut(win).expect("w");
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
            });
        });
    }

    g.finish();
}

fn bench_gpu_pipeline(c: &mut Criterion) {
    let mut g = c.benchmark_group("gpu_pipeline");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "bench-gpu-1080p",
            LogicalSize::new(px(1920.0), px(1080.0)),
            ScaleFactor::ONE,
        )
        .expect("1080p bench window");
    let (quote_node, anim_node) = {
        let w = headless.window_mut(win).expect("w");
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
        let mut first_cell = header;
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
            for c_idx in 0..8 {
                let cell = ctx.mount_box(
                    row,
                    LayoutStyle::default().width(px(220.0)).height(px(18.0)),
                    VisualStyle::default().with_background(Color::hex(0x1C2331)),
                );
                if r == 0 && c_idx == 0 {
                    first_cell = cell;
                }
            }
        }
        (quote, first_cell)
    };
    let _ = headless.step_window(win, 16.0).expect("init");

    g.bench_function("terminal_1080p_full_repaint", |b| {
        b.iter(|| {
            headless.window_mut(win).expect("w").mark_scene_dirty();
            let out = headless.step_window(win, 16.0).expect("full");
            black_box(out.render_stats.draw_calls);
        });
    });

    let mut tick_seq = 0u64;
    g.bench_function("terminal_1080p_partial_quote_tick", |b| {
        b.iter(|| {
            tick_seq += 1;
            let _ = headless.window_mut(win).expect("w").set_text_paint_only(
                quote_node,
                format!("BTC-USDT {:.2}", 98_400.0 + (tick_seq % 99) as f64),
            );
            let out = headless.step_window(win, 16.0).expect("partial");
            black_box(out.render_stats.draw_calls);
        });
    });

    headless.window_mut(win).expect("w").animate_scalar(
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
    let _ = headless.step_window(win, 16.0).expect("prime motion");
    g.bench_function("terminal_1080p_motion_only", |b| {
        b.iter(|| {
            let out = headless.step_window(win, 16.0).expect("motion");
            black_box(out.motion_only_update);
        });
    });
    g.finish();
}

fn bench_select_and_multiselect(c: &mut Criterion) {
    let mut g = c.benchmark_group("select_and_multiselect");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "bench-multi-select",
            LogicalSize::new(px(1280.0), px(720.0)),
            ScaleFactor::ONE,
        )
        .expect("multi-select bench window");
    let theme = Theme::from_config(ThemeConfig {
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
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mc_h = MultiCombobox::new(opts_2k.clone(), vec![0, 1])
            .animate_enter(false)
            .mount(&mut ctx, root);
        let ms_h = MultiSelect::new(opts_2k, vec![0, 1])
            .animate_enter(false)
            .mount(&mut ctx, root);
        (mc_h, ms_h)
    };
    let _ = headless.step_window(win, 16.0).expect("init");

    g.bench_function("multi_combobox_open_2k", |b| {
        b.iter(|| {
            {
                let w = headless.window_mut(win).expect("w");
                let _ = mc.open(w, false);
            }
            let out = headless.step_window(win, 16.0).expect("open");
            black_box(out.render_stats.draw_calls);
            {
                let w = headless.window_mut(win).expect("w");
                let _ = mc.close(w);
            }
            let _ = headless.step_window(win, 16.0).expect("close");
        });
    });

    {
        let w = headless.window_mut(win).expect("w");
        let _ = mc.open(w, false);
    }
    let _ = headless.step_window(win, 16.0).expect("open for filter");
    let (search_node, vp_node) = {
        let w = headless.window(win).expect("w");
        let panel = w.top_popup_root().expect("mc panel");
        let scroll_outer = *w.children(panel).last().expect("scroll outer");
        let vp = w.first_child(scroll_outer).expect("vp");
        let mut stack = vec![panel];
        let mut sn: Option<NodeId> = None;
        while let Some(n) = stack.pop() {
            if w.editor(n).is_some() {
                sn = Some(n);
                break;
            }
            for c_id in w.children(n) {
                stack.push(c_id);
            }
        }
        (sn.expect("search node"), vp)
    };

    let mut filter_toggle = false;
    g.bench_function("multi_combobox_filter_2k", |b| {
        b.iter(|| {
            filter_toggle = !filter_toggle;
            let q = if filter_toggle { "15" } else { "tier-3" };
            {
                let w = headless.window_mut(win).expect("w");
                w.set_editor_text_undoable(search_node, q, true);
            }
            headless.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
            let out = headless.step_window(win, 16.0).expect("filter");
            black_box(out.render_stats.draw_calls);
        });
    });

    {
        let w = headless.window_mut(win).expect("w");
        w.set_editor_text_undoable(search_node, "", true);
    }
    headless.key_tap(win, KeyCode::ArrowRight, Modifiers::empty());
    let _ = headless.step_window(win, 16.0).expect("clear filter");

    g.bench_function("multi_combobox_toggle_in_place", |b| {
        b.iter(|| {
            {
                let w = headless.window_mut(win).expect("w");
                let _ = mc.toggle(w, 2, &theme);
            }
            let out = headless.step_window(win, 16.0).expect("toggle");
            black_box(out.render_stats.draw_calls);
        });
    });

    let mut scroll_y = 0.0f32;
    g.bench_function("multi_combobox_scroll_ring_recycle_2k", |b| {
        b.iter(|| {
            scroll_y = if scroll_y < 1500.0 {
                scroll_y + 300.0
            } else {
                0.0
            };
            {
                let w = headless.window_mut(win).expect("w");
                let _ = w.set_scroll_offset(vp_node, LogicalPoint::new(px(0.0), px(scroll_y)));
            }
            let out = headless.step_window(win, 16.0).expect("scroll");
            black_box(out.render_stats.draw_calls);
        });
    });

    {
        let w = headless.window_mut(win).expect("w");
        let _ = mc.close(w);
        let _ = ms.open(w, false);
    }
    let _ = headless.step_window(win, 16.0).expect("ms open");

    g.bench_function("multi_select_toggle_paint_only", |b| {
        b.iter(|| {
            {
                let w = headless.window_mut(win).expect("w");
                let _ = ms.toggle(w, 2, &theme);
            }
            let out = headless.step_window(win, 16.0).expect("ms toggle");
            black_box(out.did_layout);
        });
    });

    {
        let w = headless.window_mut(win).expect("w");
        let _ = ms.close(w);
    }
    g.finish();
}

fn bench_brand_loader_motion_step(c: &mut Criterion) {
    let mut g = c.benchmark_group("brand_loader");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "bench-brand-loader-1080p",
            LogicalSize::new(px(1920.0), px(1080.0)),
            ScaleFactor::ONE,
        )
        .expect("brand loader bench window");
    {
        let w = headless.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        BrandLoader::new(px(36.0)).mount(&mut ctx, root);
        let row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        for _ in 0..8 {
            BrandLoader::new(px(24.0)).mount(&mut ctx, row);
        }
    }
    let _ = headless.step_window(win, 16.0).expect("init");
    g.bench_function("brand_loader_motion_step_1080p", |b| {
        b.iter(|| {
            let out = headless.step_window(win, 16.0).expect("step");
            black_box(out.motion_only_update);
        });
    });
    g.finish();
}

criterion_group!(
    ui_benches,
    bench_reactive,
    bench_layout_and_scene,
    bench_text_and_animation,
    bench_render_and_finance,
    bench_gpu_pipeline,
    bench_select_and_multiselect,
    bench_brand_loader_motion_step
);
criterion_main!(ui_benches);

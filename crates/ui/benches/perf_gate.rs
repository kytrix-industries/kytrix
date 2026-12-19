use std::{cell::Cell, hint::black_box, rc::Rc, sync::Arc, time::Instant};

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
        select::{MultiCombobox, SelectOption},
    },
    event::{InputKind, KeyCode, Modifiers, ScrollDelta, ScrollPhase},
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        numeric::NumericText,
        treemap::{
            TREEMAP_GUTTER, TreemapItem, TreemapTone, compute_treemap_layout, fit_treemap_top_k,
        },
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, format::format_price, surface::CanvasRoot},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    perf::PerfSuite,
    reactive::ReactiveRuntime,
    style::{Clip, LayoutStyle, VisualStyle},
    text::{
        atlas::{GlyphAtlas, GlyphKey},
        shaper::{TextShaper, TextStyle},
    },
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
    tree::{NodeId, ScrollAxes},
};

fn main() {
    PerfSuite::spin_warmup_cpu();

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
    let mut suite = PerfSuite::new(backend);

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
    suite.measure_us("motion_only_step_800_us", 3, 25, 50_000.0, || {
        let o = headless.step_window(win, 16.0).expect("motion step");
        black_box(o.motion_only_update);
    });

    headless
        .window_mut(win)
        .expect("w")
        .cancel_node_animations(anim_node);
    let _ = headless.step_window(win, 16.0).expect("settle");

    let mut seq = 0u64;
    suite.measure_us("incremental_layout_800_us", 3, 20, 100_000.0, || {
        seq += 1;
        let w = headless.window_mut(win).expect("w");
        let _ = w.set_text(
            leaf_text,
            format!("BTC-USDT {:.2}", 98400.0 + (seq % 97) as f64),
        );
        let o = headless.step_window(win, 16.0).expect("layout step");
        black_box(o.layout_report.roots_computed);
    });

    headless.activate_a11y(win);
    let _ = headless.take_a11y_update(win).expect("initial a11y");
    let mut a11y_seq = 0u64;
    suite.measure_batched_us("a11y_incremental_1_of_800_us", 3, 25, 10_000.0, || {
        a11y_seq += 1;
        headless
            .window_mut(win)
            .expect("w")
            .set_a11y_value(a11y_target, Some(SmolStr::from(format!("v{a11y_seq}"))));
        let upd = headless.take_a11y_update(win).expect("inc a11y");
        black_box(upd.nodes.len());
    });

    {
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
        suite.measure_batched_us("reactive_fanout_100_us", 5, 30, 5_000.0, || {
            i = i.wrapping_add(1);
            rt.write(sig, i);
            rt.flush(&mut w);
        });
        black_box(acc.get());
    }

    {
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
        suite.measure_us("chart_2000_candles_us", 2, 15, 150_000.0, || {
            headless.window_mut(cwin).expect("w").mark_scene_dirty();
            let o = headless.step_window(cwin, 16.0).expect("chart step");
            black_box(o.render_stats.chart_triangles);
        });
    }

    {
        let weights: Vec<f64> = (0..4000)
            .map(|i| 1_000_000.0 / ((i as f64) + 1.0).powf(2.2))
            .collect();
        let bounds = LogicalRect::new(px(0.0), px(0.0), px(1200.0), px(800.0));
        suite.measure_batched_us("treemap_4000_us", 2, 15, 50_000.0, || {
            let rects = compute_treemap_layout(&weights, bounds, 1.0);
            black_box(rects.len());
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
        suite.measure_batched_us("treemap_top30_fit_us", 5, 30, 100.0, || {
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
    }

    {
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
        suite.measure_us("virtual_grid_50k_mount_us", 2, 15, 50_000.0, || {
            let w = headless.window_mut(gwin).expect("w");
            let root = w.root();
            w.clear_children(root);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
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
    }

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
        suite.measure_us("terminal_1080p_full_repaint_us", 2, 15, 50_000.0, || {
            headless.window_mut(win1080).expect("w").mark_scene_dirty();
            let o = headless.step_window(win1080, 16.0).expect("1080p full");
            black_box(o.render_stats.draw_calls);
        });
        let mut tick_seq = 0u64;
        suite.measure_us(
            "terminal_1080p_partial_quote_tick_us",
            3,
            25,
            35_000.0,
            || {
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
            },
        );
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

        headless.inject_input(
            swin,
            InputKind::Scroll {
                position: LogicalPoint::new(px(host_r.origin.x.0 + 40.0), px(host_y + 40.0)),
                delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(80.0))),
                phase: ScrollPhase::Update,
                modifiers: Modifiers::empty(),
            },
        );
        let _ = headless.step_window(swin, 16.0).expect("wheel");

        suite.measure_batched_us("scrollbar_sync_noop_us", 10, 40, 2.0, || {
            let w = headless.window_mut(swin).expect("w");
            manual_sb.sync(w, 200.0, 1000.0, 0.0);
        });
        let mut sb_scroll_seq = 0u64;
        suite.measure_batched_us("scrollbar_sync_scroll_us", 10, 40, 10.0, || {
            sb_scroll_seq += 1;
            let off = ((sb_scroll_seq * 13) % 800) as f32;
            let w = headless.window_mut(swin).expect("w");
            manual_sb.sync(w, 200.0, 1000.0, off);
        });

        headless.inject_input(
            swin,
            InputKind::PointerMove {
                position: LogicalPoint::new(px(host_right - 4.0), px(host_y + 40.0)),
                modifiers: Modifiers::empty(),
            },
        );
        suite.measure_us("scrollbar_hover_motion_frame_us", 3, 25, 50_000.0, || {
            let o = headless.step_window(swin, 1.0).expect("hover expand anim");
            black_box(o.motion_only_update);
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
        let mut mc = {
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
            MultiCombobox::new(opts_2k, vec![0, 1])
                .animate_enter(false)
                .mount(&mut ctx, root)
        };
        let _ = headless.step_window(ms_win, 16.0).expect("ms init");

        let (warm_cnt, sample_cnt) = if cfg!(debug_assertions) {
            (1usize, 3usize)
        } else {
            (2usize, 15usize)
        };
        suite.measure_probe_us("multi_combobox_2k_open_us", 25_000.0, || {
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
            let mut samples = Vec::with_capacity(sample_cnt);
            for _ in 0..sample_cnt {
                let t0 = Instant::now();
                {
                    let w = headless.window_mut(ms_win).expect("w");
                    let _ = mc.open(w, false);
                }
                let o = headless.step_window(ms_win, 16.0).expect("open bench");
                samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
                black_box(o.render_stats.draw_calls);
                {
                    let w = headless.window_mut(ms_win).expect("w");
                    let _ = mc.close(w);
                }
                let _ = headless.step_window(ms_win, 16.0).expect("close bench");
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        });

        {
            let w = headless.window_mut(ms_win).expect("w");
            assert!(mc.open(w, false));
        }
        let _ = headless.step_window(ms_win, 16.0).expect("mc open");
        let (search_node, vp_node) = {
            let w = headless.window(ms_win).expect("w");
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
                for c in w.children(n) {
                    stack.push(c);
                }
            }
            (sn.expect("search node"), vp)
        };

        let mut filter_toggle = false;
        suite.measure_us("multi_combobox_2k_filter_2k_us", 2, 15, 15_000.0, || {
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

        suite.measure_us("multi_combobox_2k_toggle_us", 2, 15, 10_000.0, || {
            {
                let w = headless.window_mut(ms_win).expect("w");
                let _ = mc.toggle(w, 2, &ms_theme);
            }
            let o = headless.step_window(ms_win, 16.0).expect("toggle bench");
            black_box(o.render_stats.draw_calls);
        });

        let mut scroll_y = 0.0f32;
        suite.measure_us("multi_combobox_2k_scroll_step_us", 2, 15, 10_000.0, || {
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
        {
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
        }
        let _ = headless.step_window(bl_win, 16.0).expect("bl init");
        suite.measure_us("brand_loader_motion_step_1080p_us", 3, 25, 20_000.0, || {
            let o = headless.step_window(bl_win, 16.0).expect("bl motion step");
            black_box(o.motion_only_update);
        });
        headless
            .trim_idle_resources(bl_win)
            .expect("trim bl resources");
    }

    suite.measure_us("font_targeted_first_shape_us", 1, 15, 5_000.0, || {
        let mut shaper = TextShaper::new();
        let style = TextStyle::default();
        let shaped = shaper.shape("BTC-USDT 98,432.50 永续合约", &[], &style, None);
        black_box(shaped.width);
    });

    {
        let mut shaper = TextShaper::new();
        let style = TextStyle::default().with_size(px(14.0));
        let sample = shaper.shape(
            "BTC-USDT 98,432.50 永续合约外观服务器管理新增代理0123456789",
            &[],
            &style,
            None,
        );
        let mut glyph_pool = Vec::new();
        for line in &sample.lines {
            for run in &line.runs {
                for g in &run.glyphs {
                    if g.glyph_id != 0 {
                        glyph_pool.push((
                            run.font_data.clone(),
                            run.font_key,
                            g.glyph_id,
                            run.skew_deg,
                            run.embolden,
                            run.normalized_coords.clone(),
                        ));
                    }
                }
            }
        }
        let mut rast_atlas = GlyphAtlas::new(1024, 4);
        if let Some((fd, fk, gid, skew, emb, coords)) = glyph_pool.first() {
            let warm_key = GlyphKey::new(*fk, *gid, 14.0, 0, *skew, *emb, true, coords);
            let _ = rast_atlas.get_or_rasterize(fd, warm_key, coords, 0);
        }
        let mut rast_seq = 0u32;
        suite.measure_us("glyph_rasterize_native_100_us", 2, 15, 8_000.0, || {
            rast_seq = rast_seq.wrapping_add(1);
            let size_px = 11.0 + (rast_seq % 200) as f32 * 0.25;
            for i in 0..100usize {
                let (fd, fk, gid, skew, emb, coords) = &glyph_pool[i % glyph_pool.len()];
                let key = GlyphKey::new(*fk, *gid, size_px, 0, *skew, *emb, true, coords);
                black_box(rast_atlas.get_or_rasterize(fd, key, coords, 0));
            }
        });

        let mut hit_atlas = GlyphAtlas::new(1024, 4);
        let mut hit_items = Vec::with_capacity(1000);
        for i in 0..1000usize {
            let (fd, fk, gid, skew, emb, coords) = &glyph_pool[i % glyph_pool.len()];
            let key = GlyphKey::new(*fk, *gid, 14.0, 0, *skew, *emb, true, coords);
            let _ = hit_atlas.get_or_rasterize(fd, key, coords, 0);
            hit_items.push((fd.clone(), key, coords.clone()));
        }
        suite.measure_batched_us("glyph_atlas_cache_hit_1000_us", 3, 25, 100.0, || {
            for (fd, key, coords) in &hit_items {
                black_box(hit_atlas.get_or_rasterize(fd, *key, coords, 0));
            }
        });

        let mut fast_shaper = TextShaper::new();
        let _ = fast_shaper.shape("BTC-USDT 0.00 永续", &[], &style, None);
        let labels: Vec<String> = (0..4000usize)
            .map(|i| format!("BTC-永续 #{i:04}"))
            .collect();
        let mut label_off = 0usize;
        suite.measure_batched_us("fast_shaper_cjk_latin_200_us", 2, 20, 500.0, || {
            let base = label_off;
            label_off = (label_off + 200) % 3800;
            for i in 0..200usize {
                let shaped = fast_shaper.shape(&labels[base + i], &[], &style, None);
                black_box(shaped.width);
            }
        });
    }

    #[cfg(target_os = "windows")]
    {
        let pso_iters = if cfg!(debug_assertions) { 3 } else { 9 };
        suite.measure_probe_us("pso_library_load_all_9_us", 15_000.0, || {
            ui::perf::bench_pso_library_load_all_9_us(pso_iters)
        });
        let wm_iters = if cfg!(debug_assertions) { 5 } else { 40 };
        suite.measure_probe_us("modal_wm_size_nonblocking_us", 500.0, || {
            ui::perf::bench_modal_wm_size_nonblocking_us(wm_iters)
        });
    }

    #[cfg(target_os = "macos")]
    {
        let warm_iters = if cfg!(debug_assertions) { 2 } else { 7 };
        suite.measure_probe_us("metal_warm_binary_archive_init_us", 50_000.0, || {
            ui::perf::bench_metal_warm_binary_archive_init_us(warm_iters)
        });
        let rb_iters = if cfg!(debug_assertions) { 2 } else { 7 };
        suite.measure_probe_us("metal_first_frame_with_readback_us", 100_000.0, || {
            ui::perf::bench_metal_first_frame_with_readback_us(rb_iters)
        });
        let mf_iters = if cfg!(debug_assertions) { 2 } else { 9 };
        suite.measure_probe_us("mac_fonts_targeted_load_us", 50_000.0, || {
            ui::perf::bench_mac_fonts_targeted_load_us(mf_iters)
        });

        let cards_win = headless
            .create_window(
                "perf-1000-cards-metal",
                LogicalSize::new(px(1440.0), px(900.0)),
                ScaleFactor::new(2.0),
            )
            .expect("1000 cards win");
        let motion_card = {
            let w = headless.window_mut(cards_win).expect("w");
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
                            .with_shadow(ui::style::ShadowStyle {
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
        let _ = headless.step_window(cards_win, 16.0).expect("cards init");
        suite.measure_us("ui_1000_cards_metal_frame_us", 2, 15, 80_000.0, || {
            headless
                .window_mut(cards_win)
                .expect("w")
                .mark_scene_dirty();
            let o = headless.step_window(cards_win, 16.0).expect("cards frame");
            black_box(o.render_stats.draw_calls);
        });
        {
            let w = headless.window_mut(cards_win).expect("w");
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
        let _ = headless
            .step_window(cards_win, 16.0)
            .expect("cards motion prime");
        suite.measure_us("ui_motion_only_frame_us", 3, 25, 25_000.0, || {
            let o = headless.step_window(cards_win, 16.0).expect("cards motion");
            black_box(o.motion_only_update);
        });
        headless.trim_idle_resources(cards_win).expect("trim cards");

        let bd_win = headless
            .create_window(
                "perf-backdrop-blur-metal",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::new(2.0),
            )
            .expect("bd win");
        let bd_bg = {
            let w = headless.window_mut(bd_win).expect("w");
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
        let _ = headless.step_window(bd_win, 16.0).expect("bd init");
        let mut bd_seq = 0u8;
        suite.measure_us("ui_backdrop_blur_metal_frame_us", 2, 15, 50_000.0, || {
            bd_seq = bd_seq.wrapping_add(1);
            let w = headless.window_mut(bd_win).expect("w");
            let _ = w.set_visual_style(
                bd_bg,
                VisualStyle::default().with_background(Color::rgba8(
                    20 + (bd_seq % 40),
                    28,
                    40,
                    255,
                )),
            );
            let o = headless.step_window(bd_win, 16.0).expect("bd step");
            black_box(o.render_stats.draw_calls);
        });
        headless.trim_idle_resources(bd_win).expect("trim bd");

        let dense_win = headless
            .create_window(
                "perf-chart-dense-metal",
                LogicalSize::new(px(1280.0), px(720.0)),
                ScaleFactor::ONE,
            )
            .expect("dense chart win");
        {
            let w = headless.window_mut(dense_win).expect("w");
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
        let init_dense = headless.step_window(dense_win, 16.0).expect("dense init");
        assert!(init_dense.render_stats.chart_triangles >= 5_000);
        suite.measure_us("chart_dense_metal_frame_us", 2, 15, 100_000.0, || {
            headless
                .window_mut(dense_win)
                .expect("w")
                .mark_scene_dirty();
            let o = headless.step_window(dense_win, 16.0).expect("dense step");
            black_box(o.render_stats.chart_triangles);
        });
        headless.trim_idle_resources(dense_win).expect("trim dense");
    }

    suite.finish();
}

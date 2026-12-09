use ui_core::{
    headless::{HeadlessApp, HeadlessBackend, save_snapshot_png},
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
    text::TextAlign,
};
use ui_kit::prelude::*;

fn sample_candles() -> Vec<OhlcBar> {
    let deltas = [
        42.0f32, 68.0, -36.0, 58.0, 88.0, -48.0, 26.0, 102.0, -22.0, 64.0, -78.0, -34.0, 52.0,
        76.0, 30.0, -54.0, 86.0, 112.0, -40.0, 36.0, 72.0, -28.0, 60.0, 84.0, -64.0, 44.0, 80.0,
        48.0, -26.0, 68.0, 96.0, -38.0, 54.0, 40.0, -58.0, 88.0, 58.0, -30.0, 82.0, 50.0, -20.0,
        74.0, 46.0, 64.0,
    ];
    let mut bars = Vec::with_capacity(deltas.len());
    let mut p = 93420.0f32;
    for (i, &d) in deltas.iter().enumerate() {
        let open = p;
        let close = open + d * 0.85;
        let high = open.max(close) + 24.0 + ((i * 37) % 52) as f32;
        let low = open.min(close) - 22.0 - ((i * 29) % 48) as f32;
        let volume = 200.0 + ((i * 97) % 620) as f32 + d.abs() * 3.2;
        bars.push(OhlcBar {
            open,
            high,
            low,
            close,
            volume,
        });
        p = close;
    }
    bars
}

fn render_terminal(appearance: Appearance, out_path: &str) {
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = headless
        .create_window(
            "Kytrix Terminal Showcase",
            LogicalSize::new(px(1280.0), px(760.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    let theme = Theme::from_config(ThemeConfig {
        appearance,
        ..Default::default()
    });

    {
        let window = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(window, theme);

        let canvas = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
        );

        let amb_a = ctx.theme.palette.ambient_primary;
        let amb_b = ctx.theme.palette.ambient_secondary;
        ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(60.0), px(30.0))
                .size(px(340.0), px(180.0)),
            VisualStyle::default().with_shadow(ui_core::style::ShadowStyle {
                offset: LogicalPoint::ZERO,
                blur: px(160.0),
                spread: px(40.0),
                color: amb_a,
            }),
        );
        ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(820.0), px(480.0))
                .size(px(360.0), px(200.0)),
            VisualStyle::default().with_shadow(ui_core::style::ShadowStyle {
                offset: LogicalPoint::ZERO,
                blur: px(170.0),
                spread: px(40.0),
                color: amb_b,
            }),
        );

        let up_col = ctx.theme.palette.market_up;
        TickerStrip::new("BTC-PERP", "94,284.50", 2.48)
            .badge("50x")
            .stats(vec![
                TickerStat::new("Mark Price", "94,281.20"),
                TickerStat::new("24h High / Low", "95,120 / 91,640"),
                TickerStat::new("24h Volume", "4.82B USDT"),
                TickerStat::new("Funding", "+0.0112%").color(up_col),
                TickerStat::new("Open Interest", "18.42B"),
            ])
            .feed(FeedStatus::Connected {
                latency_ms: 9,
                hz: 144,
            })
            .mount(&mut ctx, canvas);

        let body = ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );

        let left_col = ctx.mount_box(
            body,
            LayoutStyle::default()
                .column()
                .width(px(292.0))
                .height_percent(1.0)
                .gap(px(0.0), px(8.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let watch_card = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(&mut ctx, left_col);
        let (_, watch_actions) = PanelHeader::new("Watchlist")
            .subtitle("PERP · INDEX")
            .mount(&mut ctx, watch_card);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("perp", "Perp"),
                SegmentedOption::new("idx", "Index"),
            ],
            0,
        )
        .mount(&mut ctx, watch_actions);

        let watch_items: [(&str, f64, usize, f64, [f32; 8]); 6] = [
            (
                "BTC-PERP",
                94284.5,
                1,
                2.48,
                [42.0, 46.0, 44.0, 51.0, 55.0, 59.0, 64.0, 72.0],
            ),
            (
                "ETH-PERP",
                3418.20,
                2,
                1.92,
                [38.0, 36.0, 41.0, 45.0, 43.0, 50.0, 55.0, 61.0],
            ),
            (
                "SOL-PERP",
                214.65,
                2,
                -1.14,
                [68.0, 65.0, 66.0, 60.0, 58.0, 54.0, 51.0, 47.0],
            ),
            (
                "HYPE-PERP",
                28.420,
                3,
                6.35,
                [22.0, 26.0, 31.0, 39.0, 48.0, 58.0, 69.0, 82.0],
            ),
            (
                "NVDA",
                146.84,
                2,
                0.86,
                [48.0, 49.0, 52.0, 51.0, 54.0, 56.0, 58.0, 60.0],
            ),
            (
                "SPX",
                6084.2,
                1,
                -0.22,
                [58.0, 57.0, 59.0, 56.0, 55.0, 56.0, 54.0, 53.0],
            ),
        ];
        let mut grid_model =
            DataGridModel::uniform(watch_items.len(), ctx.theme.density.row_height, px(200.0));
        grid_model.selected_row = Some(0);
        let grid = DataGrid::new(vec![
            GridColumn::new("sym", "Symbol", 1.2),
            GridColumn::new("spark", "24h", 0.9)
                .center()
                .fixed(px(58.0)),
            GridColumn::new("px", "Last", 1.0).numeric(),
            GridColumn::new("chg", "Chg", 0.85)
                .numeric()
                .sort(SortDirection::Descending),
        ]);
        grid.mount_virtual(&mut ctx, watch_card, &grid_model, |ctx, cell, r, c, _| {
            let (sym, price, dec, chg, pts) = watch_items[r];
            match c {
                0 => {
                    ctx.mount_text(
                        cell,
                        sym,
                        TextRole::Label,
                        ctx.theme.palette.text_primary,
                        LayoutStyle::default(),
                    );
                }
                1 => {
                    Sparkline::new(&pts, chg >= 0.0)
                        .size(px(52.0), px(16.0))
                        .mount(ctx, cell);
                }
                2 => {
                    NumericText::from_price(price, dec)
                        .align(TextAlign::End)
                        .mount(ctx, cell, LayoutStyle::default().width_percent(1.0));
                }
                _ => {
                    PriceDelta::percent(chg).inline().mount(ctx, cell);
                }
            }
        });

        let news_card = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0),
            )
            .mount(&mut ctx, left_col);
        let (_, news_actions) = PanelHeader::new("Intelligence Feed")
            .subtitle("News · X")
            .mount(&mut ctx, news_card);
        Badge::new("Live AI")
            .tone(BadgeTone::Accent)
            .mount(&mut ctx, news_actions);
        let news_body = ctx.mount_box(
            news_card,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        MarkdownView::new(
            "### US Spot BTC ETF Flow\nNet inflow reached **+$642.8M** across 5 straight sessions (`IBIT` leading).\n\n> Whale `0x8f2e...91c4` opened **420 BTC** long on Hyperliquid, liq `$88,410`.\n\n- Core CPI MoM due in **18m** (est `0.2%` / prev `0.3%`)\n- Funding normalized across majors",
        )
        .mount(&mut ctx, news_body);

        let center_col = ctx.mount_box(
            body,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );

        let chart_card = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(410.0)),
            )
            .mount(&mut ctx, center_col);
        let (_, chart_actions) = PanelHeader::new("BTC-PERP · Candlestick")
            .subtitle("EMA7 / EMA25 · VOL")
            .mount(&mut ctx, chart_card);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("1m", "1m"),
                SegmentedOption::new("5m", "5m"),
                SegmentedOption::new("15m", "15m"),
                SegmentedOption::new("1h", "1H"),
                SegmentedOption::new("4h", "4H"),
                SegmentedOption::new("1d", "1D"),
            ],
            2,
        )
        .mount(&mut ctx, chart_actions);
        let bars = sample_candles();
        CandlestickChartView::new(&bars, px(660.0), px(374.0)).mount(&mut ctx, chart_card);

        let lower_split = ctx.mount_box(
            center_col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );

        let depth_card = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .height_percent(1.0),
            )
            .mount(&mut ctx, lower_split);
        let (_, depth_actions) = PanelHeader::new("Market Depth")
            .subtitle("Spread 0.50")
            .mount(&mut ctx, depth_card);
        Badge::new("0.001%")
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx, depth_actions);
        let bids = [
            DepthPoint {
                offset_norm: 0.00,
                cumulative_norm: 0.08,
            },
            DepthPoint {
                offset_norm: 0.16,
                cumulative_norm: 0.19,
            },
            DepthPoint {
                offset_norm: 0.34,
                cumulative_norm: 0.32,
            },
            DepthPoint {
                offset_norm: 0.52,
                cumulative_norm: 0.49,
            },
            DepthPoint {
                offset_norm: 0.74,
                cumulative_norm: 0.72,
            },
            DepthPoint {
                offset_norm: 1.00,
                cumulative_norm: 0.91,
            },
        ];
        let asks = [
            DepthPoint {
                offset_norm: 0.00,
                cumulative_norm: 0.06,
            },
            DepthPoint {
                offset_norm: 0.18,
                cumulative_norm: 0.18,
            },
            DepthPoint {
                offset_norm: 0.38,
                cumulative_norm: 0.36,
            },
            DepthPoint {
                offset_norm: 0.58,
                cumulative_norm: 0.55,
            },
            DepthPoint {
                offset_norm: 0.78,
                cumulative_norm: 0.78,
            },
            DepthPoint {
                offset_norm: 1.00,
                cumulative_norm: 0.94,
            },
        ];
        DepthChartView::new(&bids, &asks, px(326.0), px(244.0)).mount(&mut ctx, depth_card);

        let flow_card = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .height_percent(1.0),
            )
            .mount(&mut ctx, lower_split);
        PanelHeader::new("Perpetual Telemetry")
            .subtitle("Long / Short")
            .mount(&mut ctx, flow_card);
        let flow_body = ctx.mount_box(
            flow_card,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        MetricTile::new("Long / Short Ratio", "68.4%")
            .delta_pct(3.15)
            .ratio(0.684)
            .subtitle("24h Liquidations: $41.8M Shorts")
            .mount(&mut ctx, flow_body);
        MetricTile::new("Basis (Annualized)", "+14.28%")
            .unit("APR")
            .value_color(ctx.theme.palette.market_up)
            .subtitle("Next Funding in 03:41:18")
            .mount(&mut ctx, flow_body);

        let right_col = ctx.mount_box(
            body,
            LayoutStyle::default()
                .column()
                .width(px(284.0))
                .height_percent(1.0)
                .gap(px(0.0), px(8.0))
                .flex_shrink(0.0),
            VisualStyle::default(),
        );

        let ob_card = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(&mut ctx, right_col);
        let (_, ob_actions) = PanelHeader::new("Order Book")
            .subtitle("Tick 0.5")
            .mount(&mut ctx, ob_card);
        Badge::new("L2")
            .tone(BadgeTone::Accent)
            .mount(&mut ctx, ob_actions);

        let asks_ob = [
            ("94,287.5", "4.8200", "28.41", 0.86f32),
            ("94,287.0", "2.1400", "23.59", 0.72),
            ("94,286.5", "6.9500", "21.45", 0.64),
            ("94,286.0", "3.4100", "14.50", 0.44),
            ("94,285.5", "8.2200", "11.09", 0.34),
            ("94,285.0", "2.8700", "2.87", 0.12),
        ];
        for (p, s, t, r) in asks_ob {
            DepthRow::new(p, s, t, r, DepthSide::Ask).mount(&mut ctx, ob_card);
        }

        let mid_bar = ctx.mount_surface(
            ob_card,
            SurfaceRole::Sunken,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(30.0))
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .align_center()
                .justify_between(),
        );
        NumericText::raw("94,284.50")
            .role(TextRole::Heading)
            .color(ctx.theme.palette.market_up)
            .align(TextAlign::Start)
            .mount(&mut ctx, mid_bar, LayoutStyle::default());
        NumericText::raw("Index 94,280.1")
            .role(TextRole::Micro)
            .color(ctx.theme.palette.text_muted)
            .mount(&mut ctx, mid_bar, LayoutStyle::default());

        let bids_ob = [
            ("94,284.0", "5.1400", "5.14", 0.16f32),
            ("94,283.5", "9.6800", "14.82", 0.44),
            ("94,283.0", "3.2200", "18.04", 0.54),
            ("94,282.5", "4.9100", "22.95", 0.68),
            ("94,282.0", "7.4500", "30.40", 0.88),
            ("94,281.5", "2.8800", "33.28", 0.96),
        ];
        for (p, s, t, r) in bids_ob {
            DepthRow::new(p, s, t, r, DepthSide::Bid).mount(&mut ctx, ob_card);
        }

        let ticket = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .flex_grow(1.0),
            )
            .mount(&mut ctx, right_col);
        let (_, ticket_actions) = PanelHeader::new("Order Ticket").mount(&mut ctx, ticket);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("lmt", "Limit"),
                SegmentedOption::new("mkt", "Market"),
            ],
            0,
        )
        .mount(&mut ctx, ticket_actions);

        let form = ctx.mount_box(
            ticket,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        NumericInput::new("94,284.5")
            .label("Limit Price")
            .unit("USDT")
            .focused(true)
            .mount(&mut ctx, form);
        NumericInput::new("0.2500")
            .label("Order Size")
            .unit("BTC")
            .mount(&mut ctx, form);

        let pct_row = ctx.mount_box(
            form,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        for pct in ["25%", "50%", "75%", "100%"] {
            let cell = ctx.mount_box(
                pct_row,
                LayoutStyle::default().flex_grow(1.0),
                VisualStyle::default(),
            );
            Button::new(pct)
                .tone(ButtonTone::Glass)
                .size(ControlSize::Xs)
                .full_width(true)
                .tabular(true)
                .mount(&mut ctx, cell);
        }

        let act_row = ctx.mount_box(
            form,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        let buy_slot = ctx.mount_box(
            act_row,
            LayoutStyle::default().flex_grow(1.0),
            VisualStyle::default(),
        );
        Button::new("Buy / Long")
            .tone(ButtonTone::Buy)
            .size(ControlSize::Md)
            .full_width(true)
            .mount(&mut ctx, buy_slot);
        let sell_slot = ctx.mount_box(
            act_row,
            LayoutStyle::default().flex_grow(1.0),
            VisualStyle::default(),
        );
        Button::new("Sell / Short")
            .tone(ButtonTone::Sell)
            .size(ControlSize::Md)
            .full_width(true)
            .mount(&mut ctx, sell_slot);

        let root = ctx.root();
        ContextMenu::new(
            vec![
                MenuItem::Header("BTC-PERP @ 94,284.50".into()),
                MenuItem::action("alert", "Set Price Alert")
                    .with_icon(IconName::Bell)
                    .with_shortcut("Alt+A"),
                MenuItem::action("copy", "Copy Exact Value")
                    .with_icon(IconName::Copy)
                    .with_shortcut("Ctrl+C"),
                MenuItem::Separator,
                MenuItem::action("buy", "Quick Limit Buy")
                    .with_icon(IconName::ArrowUp)
                    .with_tone(MenuTone::Buy)
                    .with_shortcut("B"),
            ],
            LogicalPoint::new(px(740.0), px(120.0)),
        )
        .highlighted(Some(1))
        .mount(&mut ctx, root, None);
    }

    let outcome = headless.step_window(win, 16.0).expect("step");
    let img = headless.readback(win).expect("readback");
    save_snapshot_png(&img, out_path).expect("save png");
    println!(
        "Rendered {out_path} via {} in {} us | draw_calls={} effects={} glyphs={} chart_tris={}",
        outcome.render_stats.backend_name,
        outcome.render_stats.frame_time_us,
        outcome.render_stats.draw_calls,
        outcome.render_stats.effect_quads,
        outcome.render_stats.glyph_quads,
        outcome.render_stats.chart_triangles,
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_dir = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("target/ui_kit_snapshots");
    std::fs::create_dir_all(out_dir).expect("mkdir");
    render_terminal(
        Appearance::Dark,
        &format!("{out_dir}/terminal_obsidian_dark.png"),
    );
    render_terminal(
        Appearance::Light,
        &format!("{out_dir}/terminal_obsidian_light.png"),
    );
}

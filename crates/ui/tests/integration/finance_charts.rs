use std::{cell::RefCell, rc::Rc};

use ui::{
    chart::{
        ActiveBarGlow, ActiveBarGlowShape, BarInstance, ChartContent, ChartLayer, ColoredMesh,
        ColoredVertex, DiscInstance, PolylineLayer, TessellatedChart,
    },
    color::Color,
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        depth_bar::{DepthRow, DepthSide},
        gauge::ArcGauge,
        numeric::NumericText,
        plot_frame::{
            PlotRect, PlotTooltipLine, PlotTooltipPlacement, compute_nice_scale,
            mount_clamped_tooltip, push_horizontal_grid, push_vertical_crosshair,
        },
        treemap::{
            TREEMAP_GUTTER, TreemapItem, TreemapPool, TreemapTone, TreemapView,
            compute_treemap_layout, compute_treemap_layout_into, fit_treemap_top_k,
        },
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    theme::{TextRole, Theme},
};

#[test]
fn nice_scale_plot_rect_treemap_layout_and_top_k_fit() {
    let s1 = compute_nice_scale(100.0, 200.0, 5);
    assert!(s1.max >= 200.0 && s1.min <= 100.0 && !s1.ticks.is_empty());
    let s_nan = compute_nice_scale(f64::NAN, 10.0, 4);
    assert!(s_nan.min.is_finite() && s_nan.max.is_finite());
    let s_const = compute_nice_scale(42.0, 42.0, 4);
    assert!(s_const.max > s_const.min);
    let _ = compute_nice_scale(-1e9, 1e9, 2);

    let plot = PlotRect::new(10.0, 20.0, 200.0, 100.0);
    let y_mid = plot.value_to_y(150.0, 100.0, 200.0);
    assert!((y_mid - 70.0).abs() < 1.0);
    let x0 = plot.index_to_x(0, 10);
    assert_eq!(plot.x_to_index(x0, 10), Some(0));
    assert!(plot.x_to_index(0.0, 0).is_none());

    let mut content = ChartContent::default();
    push_horizontal_grid(
        &mut content,
        plot,
        &[100.0, 150.0, 200.0],
        Color::WHITE,
        true,
    );
    push_vertical_crosshair(&mut content, plot, 50.0, Color::WHITE);
    assert!(!content.layers.is_empty());

    let bounds = LogicalRect::new(px(0.0), px(0.0), px(400.0), px(300.0));
    let weights = [500.0, 250.0, 125.0, 62.5, 1e-309];
    let rects = compute_treemap_layout(&weights, bounds, 2.0);
    let mut into_buf = Vec::new();
    compute_treemap_layout_into(&weights, bounds, 2.0, &mut into_buf);
    assert_eq!(rects.len(), into_buf.len());
    for r in &rects {
        assert!(r.rect.size.width.0 >= 0.0 && r.rect.size.height.0 >= 0.0);
    }

    let items: Vec<TreemapItem> = (0..12)
        .map(|i| TreemapItem {
            id: format!("id-{i}").into(),
            title: format!("SYM{i}").into(),
            subtitle: if i == 0 { "".into() } else { "+1.5%".into() },
            weight: 100.0 / (i as f64 + 1.0),
            tone: match i % 3 {
                0 => TreemapTone::Up,
                1 => TreemapTone::Down,
                _ => TreemapTone::Flat,
            },
        })
        .collect();
    let mut scratch = Vec::new();
    let mut fitted = Vec::new();
    fit_treemap_top_k(&items, bounds, TREEMAP_GUTTER, 8, &mut scratch, &mut fitted);
    assert!(fitted.len() <= 8);
}

#[test]
fn data_grid_50k_arc_gauge_depth_row_numeric_text_and_treemap_pool() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "finance-widgets",
            LogicalSize::new(px(800.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::dark();
    let tm_items: Vec<TreemapItem> = (0..6)
        .map(|i| TreemapItem {
            id: format!("sym-{i}").into(),
            title: format!("BTC{i}").into(),
            subtitle: if i % 2 == 0 {
                "+2.1%".into()
            } else {
                "-1.4%".into()
            },
            weight: 100.0 / (i as f64 + 1.0),
            tone: if i % 2 == 0 {
                TreemapTone::Up
            } else {
                TreemapTone::Down
            },
        })
        .collect();
    let (grid, mut gauge, depth_bid, mut pool) = {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default().column().gap(px(0.0), px(8.0)),
        );

        let cols = vec![
            GridColumn::new("sym", "Symbol", 1.2).fixed(px(120.0)),
            GridColumn::new("px", "Price", 1.0).right().numeric(),
            GridColumn::new("st", "Side", 0.8).center(),
        ];
        let mut model = DataGridModel::uniform(50_000, px(28.0), px(240.0));
        model.scroll_to(px(f32::NAN));
        model.scroll_to(px(1000.0));
        let grid = DataGrid::new(cols)
            .on_row_click(Some(Rc::new(RefCell::new(|_| {}))))
            .on_scroll(Some(Rc::new(RefCell::new(|_| {}))))
            .on_scroll_to(Some(Rc::new(RefCell::new(|_| {}))))
            .mount(&mut ctx, root);
        let (_range, rows) = grid.sync_rows(
            &mut ctx,
            &model,
            |r| match r % 5 {
                0 => DataGridRowKind::SpanHeader("Group A".into()),
                1 => DataGridRowKind::SpanNotice("Notice row".into()),
                _ => DataGridRowKind::Cells,
            },
            |ctx, cell, r, c, _| {
                if c == 0 {
                    ctx.mount_text(
                        cell,
                        format!("ASSET-{r}"),
                        TextRole::Numeric,
                        ctx.theme.palette.text_primary,
                        LayoutStyle::default(),
                    );
                } else {
                    NumericText::raw("98,432.50")
                        .dim_trailing_zeros(true)
                        .mount(ctx, cell, LayoutStyle::default());
                }
            },
        );
        assert!(rows.len() <= 24);

        let gauge = ArcGauge::new(
            72,
            "Health",
            px(160.0),
            px(100.0),
            theme.palette.sentiment_scale,
        )
        .mount(&mut ctx, root);
        let _small_gauge = ArcGauge::new(
            120,
            "Small",
            px(40.0),
            px(40.0),
            theme.palette.sentiment_scale,
        )
        .mount(&mut ctx, root);
        let depth_bid = DepthRow::new("98,400.0", "1.25", "123K", 0.45, DepthSide::Bid)
            .flash(true)
            .mount_with(&mut ctx, root, || {});
        DepthRow::new("98,500.0", "0.80", "80K", 0.0, DepthSide::Ask)
            .flash(false)
            .mount(&mut ctx, root);

        let (_tm_root, _rects) =
            TreemapView::new(&tm_items, LogicalSize::new(px(300.0), px(160.0)))
                .hovered(Some(0))
                .mount(&mut ctx, root, Some(Rc::new(RefCell::new(|_| {}))));

        let mut pool = TreemapPool::mount(&mut ctx, root, Some(Rc::new(RefCell::new(|_| {}))));
        let _ = pool.sync(
            &mut ctx,
            &tm_items,
            LogicalSize::new(px(320.0), px(140.0)),
            6,
            Some(0),
        );
        let _ = pool.sync(
            &mut ctx,
            &tm_items[..3],
            LogicalSize::new(px(280.0), px(120.0)),
            3,
            None,
        );
        pool.set_hovered(ctx.window, &theme, &tm_items, Some(1));
        assert!(!pool.fitted().is_empty());

        let tp_col = ctx.theme.palette.text_primary;
        let _ = mount_clamped_tooltip(
            &mut ctx,
            root,
            PlotTooltipPlacement {
                container_w: 800.0,
                container_h: 640.0,
                anchor_x: 780.0,
                anchor_y: 20.0,
            },
            "98,400".into(),
            &[PlotTooltipLine {
                label: "Price".into(),
                value: "98,400".into(),
                color: tp_col,
            }],
        );
        let _ = mount_clamped_tooltip(
            &mut ctx,
            root,
            PlotTooltipPlacement {
                container_w: 800.0,
                container_h: 640.0,
                anchor_x: 10.0,
                anchor_y: 620.0,
            },
            "Bottom".into(),
            &[],
        );
        (grid, gauge, depth_bid, pool)
    };
    let _ = app.step_window(wid, 16.0).expect("init");
    let _ = app.step_window(wid, 16.0).expect("idle check");
    {
        let w = app.window_mut(wid).expect("w");
        gauge.set_score(w, 85, "Health", &theme);
        grid.sync_theme(w, &theme);
        pool.set_visible(w, false);
        pool.set_visible(w, true);
        let _ = (grid.body_host(), grid.scrollbar(), gauge.root());
    }
    let _ = app.step_window(wid, 16.0).expect("update");
    let _ = (grid.root(), depth_bid, pool.root());
}

#[test]
fn chart_candles_hollow_ohlc_discs_mesh_dash_and_active_glows() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let wid = app
        .create_window(
            "charts",
            LogicalSize::new(px(480.0), px(360.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    {
        let w = app.window_mut(wid).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());
        let mut content = ChartContent::default();
        content.layers.push(ChartLayer::Bars(vec![
            BarInstance::candle(20.0, 8.0, 120.0, 160.0, 100.0, 180.0, Color::hex(0x2EA043))
                .with_glow(4.0, 0.4),
            BarInstance::hollow_candle(
                40.0,
                8.0,
                1.5,
                150.0,
                110.0,
                95.0,
                175.0,
                Color::hex(0xF85149),
            )
            .with_glow(3.0, 0.35),
            BarInstance::ohlc_bar(
                60.0,
                8.0,
                1.5,
                130.0,
                145.0,
                110.0,
                170.0,
                Color::hex(0x58A6FF),
            ),
        ]));
        content.push_polyline(
            PolylineLayer::new(
                vec![
                    LogicalPoint::new(px(10.0), px(150.0)),
                    LogicalPoint::new(px(80.0), px(120.0)),
                    LogicalPoint::new(px(150.0), px(140.0)),
                ],
                px(2.0),
                Color::hex(0x58A6FF),
            )
            .with_dash(6.0, 4.0)
            .with_glow(6.0, 0.4),
        );
        content.push_discs(vec![DiscInstance {
            center: LogicalPoint::new(px(100.0), px(100.0)),
            radius: 4.0,
            color: Color::WHITE,
            glow: Some((4.0, 0.4)),
        }]);
        content.push_mesh(ColoredMesh::area_strip(
            &[
                LogicalPoint::new(px(10.0), px(80.0)),
                LogicalPoint::new(px(40.0), px(60.0)),
                LogicalPoint::new(px(70.0), px(90.0)),
            ],
            120.0,
            Color::hex(0x2EA043).with_opacity(0.4),
            Color::TRANSPARENT,
        ));
        content.push_mesh(ColoredMesh {
            vertices: vec![
                ColoredVertex::new(10.0, 10.0, Color::hex(0x2EA043)),
                ColoredVertex::new(50.0, 10.0, Color::hex(0x2EA043)),
                ColoredVertex::new(30.0, 40.0, Color::hex(0x2EA043)),
            ],
            indices: vec![0, 1, 2, 999],
        });
        for shape in [
            ActiveBarGlowShape::SolidCandle {
                x_center: 20.0,
                body_width: 8.0,
                open_y: 120.0,
                close_y: 160.0,
                wick_width: 1.5,
                wick_top: 100.0,
                wick_bottom: 180.0,
            },
            ActiveBarGlowShape::HollowCandle {
                x_center: 40.0,
                body_width: 8.0,
                stroke_width: 1.5,
                wick_width: 1.5,
                open_y: 150.0,
                close_y: 110.0,
                wick_top: 95.0,
                wick_bottom: 175.0,
            },
            ActiveBarGlowShape::OhlcBar {
                x_center: 60.0,
                body_width: 8.0,
                stroke_width: 1.5,
                open_y: 130.0,
                close_y: 145.0,
                wick_top: 110.0,
                wick_bottom: 170.0,
            },
            ActiveBarGlowShape::SegmentTip {
                tip: LogicalPoint::new(px(150.0), px(140.0)),
                tip_radius: 3.0,
                stroke_width: 1.5,
                seg1_start: Some(LogicalPoint::new(px(80.0), px(120.0))),
                seg2_start: None,
            },
        ] {
            content.push_active_glow(ActiveBarGlow {
                shape,
                color: Color::hex(0x2EA043),
                inner_sigma: 2.0,
                outer_sigma: 8.0,
                inner_alpha: 0.45,
                outer_alpha: 0.25,
            });
        }
        ctx.mount_chart(
            root,
            content,
            LayoutStyle::default().size(px(400.0), px(300.0)),
        );
    }
    let out = app.step_window(wid, 16.0).expect("chart render");
    assert!(out.render_stats.chart_triangles > 0);
    let _ = TessellatedChart::default();
}

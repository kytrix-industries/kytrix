use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use smol_str::SmolStr;
use ui::{
    chart::ChartContent,
    color::Color,
    event::{InputKind, Modifiers, PointerButton, ScrollDelta, ScrollPhase},
    finance::{
        data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
        depth_bar::{DepthRow, DepthSide},
        gauge::ArcGauge,
        metric::{FeedStatus, FeedStatusPill},
        numeric::NumericText,
        plot_frame::{
            PlotRect, PlotTooltipLine, PlotTooltipPlacement, compute_nice_scale,
            mount_clamped_tooltip, push_horizontal_grid, push_vertical_crosshair,
        },
        treemap::{TreemapItem, TreemapTone, TreemapView, compute_treemap_layout},
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
    text::shaper::TextAlign,
    theme::{TextRole, Theme},
};

fn center_of(app: &HeadlessApp, win: ui::tree::WindowId, node: ui::tree::NodeId) -> LogicalPoint {
    let g = app.window(win).unwrap().node_rect(node).unwrap();
    LogicalPoint::new(
        px(g.origin.x.value() + g.size.width.value() * 0.5),
        px(g.origin.y.value() + g.size.height.value() * 0.5),
    )
}

#[test]
fn finance_charts_gauge_metrics_numeric_plot_frame_and_treemap_full_coverage() {
    let s_nan = compute_nice_scale(f64::NAN, 10.0, 5);
    assert!(!s_nan.ticks.is_empty());
    let s_zero = compute_nice_scale(0.0, 0.0, 5);
    assert!(!s_zero.ticks.is_empty());
    let s_const = compute_nice_scale(100.0, 100.0, 5);
    assert!(s_const.min < 100.0 && s_const.max > 100.0);
    assert!(!compute_nice_scale(-1e308, 1e308, 5).ticks.is_empty());
    for (lo, hi, n) in [
        (0.0, 1.0, 2),
        (0.0, 1.4, 2),
        (0.0, 2.5, 2),
        (0.0, 6.0, 2),
        (0.0, 9.0, 2),
        (10.0, 0.0, 5),
        (-0.5, 0.5, 5),
        (0.0, 3.3, 4),
        (0.0, 7.7, 3),
        (0.0, 12.0, 6),
        (0.0, 100.0, 13),
    ] {
        let sc = compute_nice_scale(lo, hi, n);
        assert!(sc.step > 0.0 && !sc.ticks.is_empty());
    }

    let plot = PlotRect::new(10.0, 20.0, 200.0, 100.0);
    assert_eq!(plot.width, 200.0);
    assert_eq!(plot.index_to_x(0, 1), 110.0);
    assert!(plot.index_to_x(2, 4) > plot.index_to_x(1, 4));
    assert_eq!(plot.x_to_index(5.0, 4), None);
    assert_eq!(plot.x_to_index(50.0, 0), None);
    assert_eq!(plot.x_to_index(110.0, 4), Some(2));
    assert!((plot.value_to_y(50.0, 0.0, 100.0) - 70.0).abs() < 0.01);
    assert_eq!(plot.value_to_y(f64::NAN, 0.0, 100.0), plot.y + plot.height);

    let mut content = ChartContent::default();
    push_horizontal_grid(&mut content, plot, &[30.0, 60.0], Color::WHITE, true);
    push_horizontal_grid(&mut content, plot, &[90.0], Color::WHITE, false);
    push_vertical_crosshair(&mut content, plot, 100.0, Color::WHITE);
    assert_eq!(content.layers.len(), 4);

    assert!(
        compute_treemap_layout(
            &[],
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
            2.0
        )
        .is_empty()
    );
    assert!(
        compute_treemap_layout(
            &[1.0],
            LogicalRect::new(px(0.0), px(0.0), px(0.5), px(100.0)),
            2.0
        )
        .is_empty()
    );
    assert!(
        compute_treemap_layout(
            &[0.0, -2.0, f64::NAN],
            LogicalRect::new(px(0.0), px(0.0), px(100.0), px(100.0)),
            2.0
        )
        .is_empty()
    );
    let tall = compute_treemap_layout(
        &[60.0, 30.0, 10.0],
        LogicalRect::new(px(0.0), px(0.0), px(80.0), px(200.0)),
        2.0,
    );
    assert_eq!(tall.len(), 3);
    let wide = compute_treemap_layout(
        &[60.0, 30.0, 10.0],
        LogicalRect::new(px(0.0), px(0.0), px(200.0), px(80.0)),
        2.0,
    );
    assert_eq!(wide.len(), 3);
    let even = compute_treemap_layout(
        &[20.0, 20.0, 20.0, 20.0],
        LogicalRect::new(px(0.0), px(0.0), px(200.0), px(80.0)),
        2.0,
    );
    assert_eq!(even.len(), 4);
    let mixed = compute_treemap_layout(
        &[60.0, 0.0, -2.0, f64::NAN, 30.0],
        LogicalRect::new(px(0.0), px(0.0), px(200.0), px(80.0)),
        2.0,
    );
    assert_eq!(mixed.len(), 2);

    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = app
        .create_window(
            "finance-cov",
            LogicalSize::new(px(800.0), px(2200.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let depth_clicked = Rc::new(Cell::new(0u32));
    let dc = Rc::clone(&depth_clicked);
    let treemap_hovered = Rc::new(RefCell::new(Vec::<Option<usize>>::new()));
    let th = Rc::clone(&treemap_hovered);

    let (depth_node, treemap_root) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(6.0)),
        );

        let bands = [
            ctx.theme.palette.danger,
            ctx.theme.palette.warning,
            ctx.theme.palette.text_muted,
            ctx.theme.palette.info,
            ctx.theme.palette.market_up,
        ];
        let small_g = ArcGauge::new(50, "Small", px(60.0), px(50.0), bands);
        assert!(small_g.build_chart(&ctx).layers.is_empty());
        small_g.mount(&mut ctx, root);
        ArcGauge::new(120, "Greed", px(160.0), px(110.0), bands).mount(&mut ctx, root);

        for status in [
            FeedStatus::Connected {
                latency_ms: 8,
                hz: 144,
            },
            FeedStatus::Reconnecting { attempt: 2, max: 5 },
            FeedStatus::Stale,
            FeedStatus::Disconnected,
        ] {
            FeedStatusPill::new(status).mount(&mut ctx, root);
        }

        NumericText::raw("123.4500")
            .dim_trailing_zeros(true)
            .unit("USDT")
            .align(TextAlign::Center)
            .mount(&mut ctx, root, LayoutStyle::default());
        NumericText::raw("123.45").dim_trailing_zeros(true).mount(
            &mut ctx,
            root,
            LayoutStyle::default(),
        );
        NumericText::raw("123").dim_trailing_zeros(true).mount(
            &mut ctx,
            root,
            LayoutStyle::default(),
        );

        DepthRow::new("100", "1.00", "1.00", 0.0, DepthSide::Bid)
            .flash(true)
            .mount(&mut ctx, root);
        let d_node = DepthRow::new("101", "2.00", "3.00", 0.5, DepthSide::Ask)
            .flash(false)
            .mount_with(&mut ctx, root, move || dc.set(dc.get() + 1));

        let tip_lines = [PlotTooltipLine {
            label: SmolStr::new_static("Close"),
            value: SmolStr::new_static("94,284"),
            color: ctx.theme.palette.text_primary,
        }];
        mount_clamped_tooltip(
            &mut ctx,
            root,
            PlotTooltipPlacement {
                container_w: 400.0,
                container_h: 200.0,
                anchor_x: 50.0,
                anchor_y: 40.0,
            },
            SmolStr::new_static("Left Fit"),
            &tip_lines,
        );
        mount_clamped_tooltip(
            &mut ctx,
            root,
            PlotTooltipPlacement {
                container_w: 400.0,
                container_h: 200.0,
                anchor_x: 380.0,
                anchor_y: 190.0,
            },
            SmolStr::new_static("Right Flip"),
            &tip_lines,
        );

        let tm_items = [
            TreemapItem {
                id: "a".into(),
                title: "BTC".into(),
                subtitle: "+3%".into(),
                weight: 50.0,
                tone: TreemapTone::Up,
            },
            TreemapItem {
                id: "b".into(),
                title: "ETH".into(),
                subtitle: "-1%".into(),
                weight: 30.0,
                tone: TreemapTone::Down,
            },
            TreemapItem {
                id: "c".into(),
                title: "SOL".into(),
                subtitle: "0%".into(),
                weight: 18.0,
                tone: TreemapTone::Flat,
            },
            TreemapItem {
                id: "d".into(),
                title: "X".into(),
                subtitle: "0%".into(),
                weight: 0.5,
                tone: TreemapTone::Up,
            },
        ];
        TreemapView::new(&tm_items, LogicalSize::new(px(260.0), px(120.0)))
            .hovered(Some(0))
            .mount(&mut ctx, root, None);
        TreemapView::new(&tm_items, LogicalSize::new(px(260.0), px(120.0)))
            .hovered(Some(1))
            .mount(&mut ctx, root, None);
        TreemapView::new(&tm_items, LogicalSize::new(px(260.0), px(30.0)))
            .mount(&mut ctx, root, None);
        let (tm_root, _) = TreemapView::new(&tm_items, LogicalSize::new(px(260.0), px(120.0)))
            .hovered(Some(2))
            .mount(
                &mut ctx,
                root,
                Some(Rc::new(RefCell::new(move |idx| th.borrow_mut().push(idx)))),
            );
        (d_node, tm_root)
    };

    app.step_window(win, 16.0).expect("step");
    let dp = center_of(&app, win, depth_node);
    app.click(win, dp.x.value(), dp.y.value());
    assert_eq!(depth_clicked.get(), 1);

    let first_tile = app.window(win).unwrap().first_child(treemap_root).unwrap();
    let tile_rect = app.window(win).unwrap().node_rect(first_tile).unwrap();
    let tp = LogicalPoint::new(
        px(tile_rect.origin.x.value() + 2.0),
        px(tile_rect.origin.y.value() + 2.0),
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: tp,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: tp,
            button: PointerButton::Secondary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(2.0), px(2.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(treemap_hovered.borrow().contains(&Some(0)));
    assert!(treemap_hovered.borrow().contains(&None));
}

#[test]
fn data_grid_all_variants_and_callbacks_full_coverage() {
    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = app
        .create_window(
            "grid-cov",
            LogicalSize::new(px(640.0), px(320.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    let row_clicks = Rc::new(Cell::new(0usize));
    let scroll_deltas = Rc::new(RefCell::new(Vec::<f32>::new()));
    let rc = Rc::clone(&row_clicks);
    let sd = Rc::clone(&scroll_deltas);

    let (grid_root, cell_row) = {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column().fill());

        let mut model = DataGridModel::uniform(5, px(26.0), px(180.0));
        model.scroll_to(px(f32::NAN));
        assert_eq!(model.scroll_y, px(0.0));
        assert!(model.list.total_height().value() > 0.0);
        model.selected_row = Some(2);

        let cols = vec![
            GridColumn::new("a", "Left", 1.0),
            GridColumn::new("b", "Center", 1.0).center(),
            GridColumn::new("c", "Right", 1.0).right().fixed(px(80.0)),
        ];
        let mut g_no_hdr_w = DataGrid::new(cols.clone());
        g_no_hdr_w.sticky_header = false;
        g_no_hdr_w.mount_virtual_with(
            &mut ctx,
            root,
            &model,
            |_| DataGridRowKind::Cells,
            |_, _, _, _, _| {},
        );

        let (gr, _, rows) = DataGrid::new(cols)
            .on_row_click(Some(Rc::new(RefCell::new(move |r| rc.set(r + 1)))))
            .on_scroll(Some(Rc::new(RefCell::new(move |dy| {
                sd.borrow_mut().push(dy)
            }))))
            .mount_virtual_with(
                &mut ctx,
                root,
                &model,
                |r| match r {
                    0 => DataGridRowKind::SpanHeader(SmolStr::new_static("Group")),
                    1 => DataGridRowKind::SpanNotice(SmolStr::new_static("Notice")),
                    _ => DataGridRowKind::Cells,
                },
                |ctx, cell, _, _, col| {
                    ctx.mount_text(
                        cell,
                        col.id.clone(),
                        TextRole::Body,
                        ctx.theme.palette.text_primary,
                        LayoutStyle::default(),
                    );
                },
            );
        (gr, rows[2])
    };

    app.step_window(win, 16.0).expect("step");
    let rp = center_of(&app, win, cell_row);
    app.click(win, rp.x.value(), rp.y.value());
    assert_eq!(row_clicks.get(), 3);

    let gp = center_of(&app, win, grid_root);
    app.inject_input(
        win,
        InputKind::Scroll {
            position: gp,
            delta: ScrollDelta::Pixels(LogicalPoint::new(px(0.0), px(20.0))),
            phase: ScrollPhase::Update,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: gp,
            modifiers: Modifiers::empty(),
        },
    );
    assert!(!scroll_deltas.borrow().is_empty());

    {
        let th = Theme::dark();
        let w = app.window_mut(win).unwrap();
        let mut ctx = UiContext::new(w, std::sync::Arc::clone(&th));
        let root = ctx.root();
        let p = ctx.theme.palette;
        let mut gauge = ArcGauge::new(
            35,
            "Fear",
            px(140.0),
            px(90.0),
            [p.danger, p.warning, p.text_muted, p.info, p.market_up],
        )
        .mount(&mut ctx, root);
        let g_root = gauge.root();
        let label_children = ctx.window.children(g_root);
        let overlay = *label_children.last().unwrap();
        let label_node = *ctx.window.children(overlay).last().unwrap();
        ctx.window.remove_node(label_node);
        assert!(gauge.set_score(ctx.window, 80, "Greed", &th));
        ctx.window.remove_node(g_root);
        assert!(!gauge.set_score(ctx.window, 20, "Dead", &th));
    }
}

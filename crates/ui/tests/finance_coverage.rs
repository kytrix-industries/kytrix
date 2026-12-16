use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use smol_str::SmolStr;
use ui::{
    chart::ChartContent,
    color::{Color, linear_to_srgb_u8},
    controls::overlay::HoverCard,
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
        treemap::{
            MIN_TITLE_FS, TILE_PAD_X, TILE_PAD_Y, TREEMAP_GUTTER, TreemapFittedTile, TreemapItem,
            TreemapLayoutRect, TreemapPool, TreemapTone, TreemapView, compute_treemap_layout,
            compute_treemap_layout_into, fit_treemap_top_k,
        },
    },
    headless::{HeadlessApp, HeadlessBackend, dump_dom_nodes},
    interaction::{PopupAlign, PopupSide},
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::CanvasRoot,
    },
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::{FontFamilyRole, LayoutStyle, VisualStyle},
    text::shaper::{TextAlign, TextOverflow, TextShaper, TextStyle, TextWrap},
    theme::{MarketColorScheme, TextRole, Theme, ThemeConfig},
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

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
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
        let g_no_hdr = g_no_hdr_w.mount(&mut ctx, root);
        g_no_hdr.sync_rows(
            &mut ctx,
            &model,
            |_| DataGridRowKind::Cells,
            |_, _, _, _, _| {},
        );

        let grid_h = DataGrid::new(cols)
            .on_row_click(Some(Rc::new(RefCell::new(move |r| rc.set(r + 1)))))
            .on_scroll(Some(Rc::new(RefCell::new(move |dy| {
                sd.borrow_mut().push(dy)
            }))))
            .mount(&mut ctx, root);
        let (_, rows) = grid_h.sync_rows(
            &mut ctx,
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
        (grid_h.root(), rows[2])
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

fn make_treemap_item(
    idx: usize,
    title: &str,
    subtitle: &str,
    weight: f64,
    tone: TreemapTone,
) -> TreemapItem {
    TreemapItem {
        id: format!("tm-{idx}").into(),
        title: title.into(),
        subtitle: subtitle.into(),
        weight,
        tone,
    }
}

fn tile_aspect_ratio(r: LogicalRect) -> f32 {
    let w = r.size.width.0.max(1e-4);
    let h = r.size.height.0.max(1e-4);
    (w / h).max(h / w)
}

fn treemap_title_style(fs: f32) -> TextStyle {
    let mut st = TextStyle::default()
        .with_family_role(FontFamilyRole::Sans)
        .with_size(px(fs))
        .with_weight(700)
        .with_wrap(TextWrap::NoWrap)
        .with_overflow(TextOverflow::Clip)
        .with_max_lines(Some(1));
    st.line_height = 1.15;
    st
}

#[test]
fn squarified_treemap_aspect_ratio_and_into_equivalence() {
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(400.0), px(400.0));
    let balanced = vec![25.0; 16];
    let balanced_rects = compute_treemap_layout(&balanced, bounds, 0.0);
    assert_eq!(balanced_rects.len(), 16);
    for lr in &balanced_rects {
        let ratio = tile_aspect_ratio(lr.rect);
        assert!(
            ratio <= 1.25,
            "balanced 4x4 tile {} aspect ratio {ratio} should be near-square",
            lr.index
        );
    }

    let skewed = [100.0, 60.0, 40.0, 25.0, 15.0, 10.0, 5.0, 3.0];
    let wide_bounds = LogicalRect::new(px(0.0), px(0.0), px(800.0), px(600.0));
    let skewed_rects = compute_treemap_layout(&skewed, wide_bounds, TREEMAP_GUTTER);
    assert_eq!(skewed_rects.len(), skewed.len());
    let max_aspect = skewed_rects
        .iter()
        .map(|lr| tile_aspect_ratio(lr.rect))
        .fold(0.0f32, f32::max);
    let naive_min_aspect = (600.0f32 / (800.0 * (3.0 / 258.0))).max(1.0);
    assert!(
        max_aspect < naive_min_aspect * 0.5,
        "squarified max aspect {max_aspect} should strongly beat naive split {naive_min_aspect}"
    );

    let mut into_buf = vec![TreemapLayoutRect {
        index: 999,
        rect: LogicalRect::new(px(1.0), px(2.0), px(3.0), px(4.0)),
    }];
    compute_treemap_layout_into(&skewed, wide_bounds, TREEMAP_GUTTER, &mut into_buf);
    assert_eq!(into_buf, skewed_rects);

    compute_treemap_layout_into(&[], wide_bounds, TREEMAP_GUTTER, &mut into_buf);
    assert!(into_buf.is_empty());

    for subnormal in [
        vec![1e-320, 5e-321],
        vec![1e-320, 5e-321, f64::MIN_POSITIVE, 1e-315],
    ] {
        let rects = compute_treemap_layout(&subnormal, wide_bounds, TREEMAP_GUTTER);
        assert_eq!(rects.len(), subnormal.len());
        for lr in &rects {
            assert!(lr.rect.is_finite());
            assert!(lr.rect.size.width.0 > 0.0 && lr.rect.size.height.0 > 0.0);
            assert!(lr.rect.origin.x.0 >= wide_bounds.origin.x.0 - 1e-3);
            assert!(lr.rect.origin.y.0 >= wide_bounds.origin.y.0 - 1e-3);
            assert!(lr.rect.right().0 <= wide_bounds.right().0 + 1e-2);
            assert!(lr.rect.bottom().0 <= wide_bounds.bottom().0 + 1e-2);
        }
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let (a, b) = (rects[i].rect, rects[j].rect);
                let ox = a.origin.x.0 + 1e-2 < b.right().0 && a.right().0 > b.origin.x.0 + 1e-2;
                let oy = a.origin.y.0 + 1e-2 < b.bottom().0 && a.bottom().0 > b.origin.y.0 + 1e-2;
                assert!(!(ox && oy), "subnormal treemap overlap: {a:?} vs {b:?}");
            }
        }
    }
}

#[test]
fn fit_treemap_top_k_prefix_maximal_and_no_ellipsis_or_overflow() {
    let items = vec![
        make_treemap_item(0, "BTC", "+3.10%", 500.0, TreemapTone::Up),
        make_treemap_item(1, "ETH", "-1.20%", 250.0, TreemapTone::Down),
        make_treemap_item(2, "SOL", "+0.80%", 120.0, TreemapTone::Up),
        make_treemap_item(3, "AVAX", "0.00%", 60.0, TreemapTone::Flat),
        make_treemap_item(4, "VERYLONGSYMBOL", "-2.00%", 12.0, TreemapTone::Down),
        make_treemap_item(5, "DOGE", "+4.00%", 8.0, TreemapTone::Up),
        make_treemap_item(6, "LINK", "-0.50%", 4.0, TreemapTone::Down),
        make_treemap_item(7, "ARB", "+0.10%", 2.0, TreemapTone::Up),
    ];
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(260.0), px(140.0));
    let mut scratch = Vec::new();
    let mut fitted: Vec<TreemapFittedTile> = Vec::new();
    fit_treemap_top_k(
        &items,
        LogicalRect::new(px(0.0), px(0.0), px(0.5), px(100.0)),
        TREEMAP_GUTTER,
        30,
        &mut scratch,
        &mut fitted,
    );
    assert!(fitted.is_empty());
    fit_treemap_top_k(
        &items,
        LogicalRect::new(px(0.0), px(0.0), px(f32::NAN), px(100.0)),
        TREEMAP_GUTTER,
        30,
        &mut scratch,
        &mut fitted,
    );
    assert!(fitted.is_empty());

    let unicode_and_empty_sub = [
        make_treemap_item(0, "比特币", "€1.2B", 100.0, TreemapTone::Up),
        make_treemap_item(1, "ETH", "", 80.0, TreemapTone::Down),
    ];
    fit_treemap_top_k(
        &unicode_and_empty_sub,
        bounds,
        TREEMAP_GUTTER,
        30,
        &mut scratch,
        &mut fitted,
    );
    assert_eq!(fitted.len(), 2);
    assert!(
        fitted
            .iter()
            .any(|ft| ft.index == 0 && ft.subtitle_font_size.is_some())
    );
    assert!(
        fitted
            .iter()
            .any(|ft| ft.index == 1 && ft.subtitle_font_size.is_none())
    );

    fit_treemap_top_k(
        &items,
        bounds,
        TREEMAP_GUTTER,
        30,
        &mut scratch,
        &mut fitted,
    );

    assert!(!fitted.is_empty());
    assert!(fitted.len() < items.len());
    let mut indices: Vec<usize> = fitted.iter().map(|ft| ft.index).collect();
    indices.sort_unstable();
    let expected_prefix: Vec<usize> = (0..fitted.len()).collect();
    assert_eq!(indices, expected_prefix);

    let mut shaper = TextShaper::new();
    for ft in &fitted {
        assert!(ft.title_font_size >= MIN_TITLE_FS);
        let inner_w = ft.rect.size.width.0 - 2.0 * TILE_PAD_X;
        let inner_h = ft.rect.size.height.0 - 2.0 * TILE_PAD_Y;
        let shaped = shaper.shape(
            &items[ft.index].title,
            &[],
            &treemap_title_style(ft.title_font_size),
            None,
        );
        assert!(
            shaped.width <= inner_w && shaped.height <= inner_h,
            "tile {} title `{}` ({}x{}) overflowed inner ({}x{})",
            ft.index,
            items[ft.index].title,
            shaped.width,
            shaped.height,
            inner_w,
            inner_h
        );
    }

    let k = fitted.len();
    let next_weights: Vec<f64> = items[..=k].iter().map(|i| i.weight).collect();
    compute_treemap_layout_into(&next_weights, bounds, TREEMAP_GUTTER, &mut scratch);
    let min_style = treemap_title_style(MIN_TITLE_FS);
    let next_has_overflow = scratch.iter().any(|lr| {
        let avail_w = lr.rect.size.width.0 - 2.0 * (TILE_PAD_X + 1.5);
        let avail_h = lr.rect.size.height.0 - 2.0 * (TILE_PAD_Y + 1.5);
        let shaped = shaper.shape(&items[lr.index].title, &[], &min_style, None);
        avail_w < shaped.width + 0.5 || avail_h < shaped.height + 0.5
    });
    assert!(
        next_has_overflow,
        "prefix 0..={k} must fail to fit at least one tile at MIN_TITLE_FS"
    );

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "treemap-no-ellipsis",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let pool_root = {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().fill());
        let mut pool = TreemapPool::mount(&mut ctx, root, None);
        pool.sync(&mut ctx, &items, bounds.size, 30, None);
        pool.root()
    };
    app.step_window(win, 16.0).expect("step");
    let w = app.window(win).expect("w");
    let dom = dump_dom_nodes(w);
    for node in dom {
        if let Some(txt) = node.text {
            assert!(
                !txt.contains('…'),
                "treemap text must never use ellipsis: {txt}"
            );
        }
    }
    assert!(!w.children(pool_root).is_empty());
}

#[test]
fn treemap_pool_reuses_slots_and_node_ids_across_resizes_and_syncs() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "treemap-pool-reuse",
            LogicalSize::new(px(900.0), px(700.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let items_10: Vec<TreemapItem> = (0..10)
        .map(|i| {
            make_treemap_item(
                i,
                &format!("SYM{i}"),
                &format!("+{i}.5%"),
                1000.0 / (i as f64 + 1.0),
                if i % 2 == 0 {
                    TreemapTone::Up
                } else {
                    TreemapTone::Down
                },
            )
        })
        .collect();
    let items_6: Vec<TreemapItem> = (0..6)
        .map(|i| {
            make_treemap_item(
                i,
                &format!("ALT{i}"),
                "-0.3%",
                500.0 / (i as f64 + 1.0),
                TreemapTone::Flat,
            )
        })
        .collect();

    let hovered_events = Rc::new(RefCell::new(Vec::<Option<usize>>::new()));
    let he = Rc::clone(&hovered_events);

    let mut pool = {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().fill());
        let mut p = TreemapPool::mount(
            &mut ctx,
            root,
            Some(Rc::new(RefCell::new(move |idx| he.borrow_mut().push(idx)))),
        );
        p.sync(
            &mut ctx,
            &items_10,
            LogicalSize::new(px(800.0), px(600.0)),
            30,
            None,
        );
        assert_eq!(p.fitted().len(), 10);
        p
    };

    let initial_children = app.window(win).expect("w").children(pool.root());
    let initial_live_nodes = app.window(win).expect("w").live_node_count();
    assert_eq!(initial_children.len(), 10);

    app.step_window(win, 16.0).expect("init step");

    let first_tile_pt = center_of(&app, win, initial_children[0]);
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: first_tile_pt,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerDown {
            position: first_tile_pt,
            button: PointerButton::Primary,
            modifiers: Modifiers::empty(),
        },
    );
    app.inject_input(
        win,
        InputKind::PointerMove {
            position: LogicalPoint::new(px(850.0), px(650.0)),
            modifiers: Modifiers::empty(),
        },
    );
    assert!(hovered_events.borrow().contains(&Some(0)));
    assert!(hovered_events.borrow().contains(&None));

    {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        pool.sync(
            &mut ctx,
            &items_10,
            LogicalSize::new(px(800.0), px(600.0)),
            30,
            None,
        );
        let mut flipped_tones = items_10.clone();
        for item in &mut flipped_tones {
            item.tone = match item.tone {
                TreemapTone::Up => TreemapTone::Down,
                TreemapTone::Down => TreemapTone::Flat,
                TreemapTone::Flat => TreemapTone::Up,
            };
        }
        pool.sync(
            &mut ctx,
            &flipped_tones,
            LogicalSize::new(px(800.0), px(600.0)),
            30,
            None,
        );
    }

    {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let mut no_sub_items = items_10.clone();
        no_sub_items[0].subtitle = "".into();
        pool.sync(
            &mut ctx,
            &no_sub_items,
            LogicalSize::new(px(800.0), px(600.0)),
            30,
            None,
        );
        pool.sync(
            &mut ctx,
            &no_sub_items,
            LogicalSize::new(px(800.0), px(600.0)),
            30,
            None,
        );
        pool.sync(
            &mut ctx,
            &items_10,
            LogicalSize::new(px(800.0), px(600.0)),
            30,
            None,
        );
    }

    {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        pool.sync(
            &mut ctx,
            &items_10,
            LogicalSize::new(px(220.0), px(120.0)),
            30,
            Some(0),
        );
        assert!(pool.fitted().len() < 10);
    }
    assert_eq!(
        app.window(win).expect("w").live_node_count(),
        initial_live_nodes
    );
    assert_eq!(
        app.window(win).expect("w").children(pool.root()),
        initial_children
    );

    {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        pool.sync(
            &mut ctx,
            &items_6,
            LogicalSize::new(px(820.0), px(620.0)),
            30,
            Some(2),
        );
        assert_eq!(pool.fitted().len(), 6);
    }
    assert_eq!(
        app.window(win).expect("w").live_node_count(),
        initial_live_nodes
    );
    assert_eq!(
        app.window(win).expect("w").children(pool.root()),
        initial_children
    );
    for (idx, &tile_id) in initial_children.iter().enumerate() {
        let hidden = app
            .window(win)
            .expect("w")
            .layout_style(tile_id)
            .expect("tile layout")
            .is_display_none();
        assert_eq!(hidden, idx >= 6);
    }

    {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        pool.sync(
            &mut ctx,
            &items_10,
            LogicalSize::new(px(12.0), px(12.0)),
            30,
            None,
        );
        assert!(pool.fitted().is_empty());
        pool.sync(
            &mut ctx,
            &items_10,
            LogicalSize::new(px(800.0), px(600.0)),
            30,
            Some(1),
        );
        assert_eq!(pool.fitted().len(), 10);
    }
    assert_eq!(
        app.window(win).expect("w").live_node_count(),
        initial_live_nodes
    );
    assert_eq!(
        app.window(win).expect("w").children(pool.root()),
        initial_children
    );

    app.step_window(win, 16.0).expect("settle before hover");
    {
        let asia_theme = Theme::from_config(ThemeConfig {
            market_scheme: MarketColorScheme::Asia,
            reduce_motion: true,
        });
        let w = app.window_mut(win).expect("w");
        pool.set_hovered(w, &asia_theme, &items_10, Some(3));
        pool.set_hovered(w, &asia_theme, &items_10, Some(3));
        pool.set_hovered(w, &asia_theme, &[], Some(0));
        pool.set_hovered(w, &asia_theme, &items_10, Some(4));
        pool.set_hovered(w, &asia_theme, &items_10, None);
    }
    let hover_out = app.step_window(win, 16.0).expect("hover step");
    assert!(!hover_out.did_layout);

    {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().fill());
        let mut empty_sub_pool = TreemapPool::mount(&mut ctx, root, None);
        let empty_sub_only = [make_treemap_item(0, "SOL", "", 100.0, TreemapTone::Up)];
        empty_sub_pool.sync(
            &mut ctx,
            &empty_sub_only,
            LogicalSize::new(px(200.0), px(120.0)),
            30,
            None,
        );
        assert_eq!(empty_sub_pool.fitted().len(), 1);
        assert!(empty_sub_pool.fitted()[0].subtitle_font_size.is_none());
    }

    {
        let w = app.window_mut(win).expect("w");
        pool.set_visible(w, false);
        assert!(w.layout_style(pool.root()).unwrap().is_display_none());
        pool.set_visible(w, true);
        assert!(!w.layout_style(pool.root()).unwrap().is_display_none());
    }
}

#[test]
fn icon_empty_rasterizes_non_empty_white_matte_monochrome() {
    assert_eq!(
        IconName::from_resource_id(IconName::Empty.resource_id()),
        Some(IconName::Empty)
    );
    assert!(!IconName::Empty.svg_source().is_empty());

    let img = Icon::new(IconName::Empty)
        .size(px(16.0))
        .rasterize(ScaleFactor::ONE);
    assert_eq!(img.width, 16);
    assert_eq!(img.height, 16);

    let mut non_zero_alpha = 0usize;
    for px_rgba in img.pixels.as_chunks::<4>().0 {
        let a = px_rgba[3];
        if a > 0 {
            non_zero_alpha += 1;
            let exp = linear_to_srgb_u8(a as f32 / 255.0);
            assert_eq!(px_rgba[0], exp);
            assert_eq!(px_rgba[1], exp);
            assert_eq!(px_rgba[2], exp);
        } else {
            assert_eq!(*px_rgba, [0, 0, 0, 0]);
        }
    }
    assert!(non_zero_alpha > 0);
}

#[test]
fn persistent_hover_card_show_at_point_flips_at_edges_with_zero_layout_passes() {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "hover-card-point",
            LogicalSize::new(px(800.0), px(600.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let theme = Theme::from_config(ThemeConfig {
        market_scheme: MarketColorScheme::International,
        reduce_motion: true,
    });
    let card_size = LogicalSize::new(px(236.0), px(110.0));

    let mut hc = {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let _root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().fill());
        HoverCard::new()
            .side(PopupSide::Right)
            .align(PopupAlign::Start)
            .offset(12.0)
            .margin(8.0)
            .width(px(236.0))
            .animate_enter(false)
            .mount_persistent(&mut ctx, |c, parent| {
                c.mount_box(
                    parent,
                    LayoutStyle::default().width(px(220.0)).height(px(94.0)),
                    VisualStyle::default(),
                );
            })
    };

    app.step_window(win, 16.0).expect("init layout");

    {
        let w = app.window_mut(win).expect("w");
        hc.show_at_point(
            w,
            LogicalPoint::new(px(100.0), px(120.0)),
            Some(card_size),
            &theme,
        );
        assert!(hc.is_visible());
    }
    let step_right = app.step_window(win, 16.0).expect("show right");
    assert!(!step_right.did_layout);
    let r_right = app
        .window(win)
        .expect("w")
        .node_rect(hc.root())
        .expect("rect");
    assert!((r_right.origin.x.0 - 112.0).abs() <= 1.0);
    assert!((r_right.origin.y.0 - 120.0).abs() <= 1.0);

    {
        let w = app.window_mut(win).expect("w");
        hc.show_at_point(
            w,
            LogicalPoint::new(px(780.0), px(570.0)),
            Some(card_size),
            &theme,
        );
        assert!(hc.is_visible());
    }
    let step_flip = app.step_window(win, 16.0).expect("show flip");
    assert!(!step_flip.did_layout);
    let r_flip = app
        .window(win)
        .expect("w")
        .node_rect(hc.root())
        .expect("rect");
    assert!(
        r_flip.origin.x.0 + card_size.width.0 <= 780.0,
        "hover card should flip to the left of cursor near right viewport edge: {r_flip:?}"
    );
    assert!(
        r_flip.origin.y.0 + card_size.height.0 <= 600.0 - 8.0 + 0.5,
        "hover card should clamp inside bottom viewport margin: {r_flip:?}"
    );

    {
        let w = app.window_mut(win).expect("w");
        hc.show_at_point(w, LogicalPoint::new(px(2.0), px(2.0)), None, &theme);
    }
    let step_none_size = app.step_window(win, 16.0).expect("show fallback size");
    assert!(!step_none_size.did_layout);
    let r_clamped = app
        .window(win)
        .expect("w")
        .node_rect(hc.root())
        .expect("rect");
    assert!(r_clamped.origin.x.0 >= 8.0 - 0.5);
    assert!(r_clamped.origin.y.0 >= 8.0 - 0.5);

    {
        let w = app.window_mut(win).expect("w");
        hc.hide(w, &theme);
        assert!(!hc.is_visible());
    }
    let step_hide = app.step_window(win, 16.0).expect("hide");
    assert!(!step_hide.did_layout);

    {
        let w = app.window_mut(win).expect("w");
        hc.unmount(w);
        hc.show_at_point(w, LogicalPoint::new(px(10.0), px(10.0)), None, &theme);
        assert!(!hc.is_visible());
    }
}

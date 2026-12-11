#[cfg(not(windows))]
fn main() {
    eprintln!("ui_kit gallery requires Windows native window support");
}

#[cfg(windows)]
fn main() {
    if let Err(err) = run_gallery() {
        eprintln!("gallery error: {err}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
fn run_gallery() -> Result<(), ui_core::error::EngineError> {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        sync::Arc,
        time::Instant,
    };

    use smol_str::{SmolStr, format_smolstr};
    use ui_core::{
        app::{App, FramePacer, Window},
        event::InputKind,
        interaction::PopupId,
        math::{LogicalEdges, LogicalPoint, LogicalSize, px},
        platform::{
            types::{Dispatcher, WindowConfig},
            windows::{clipboard::Win32Clipboard, event_loop::Win32EventLoop, window::Win32Window},
        },
        reactive::{ReactiveRuntime, ReactiveTx, ScopeId, Signal},
        render::wgpu_backend::{WgpuBackendMode, WgpuRenderer},
        style::{Cursor, LayoutStyle, VisualStyle},
        tree::{DirtyFlags, NodeId},
    };
    use ui_kit::{
        controls::{
            button::{Button, ButtonTone, IconButton, SegmentedControl, SegmentedOption},
            feedback::{AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar, RatioBar, Spinner},
            input::TextInput,
            markdown::MarkdownView,
            navigation::ScrollArea,
            overlay::Dialog,
            select::{Select, SelectOption},
            tabs::{TabBar, TabItem, TabStyle},
            toggle::{CheckState, Checkbox, Switch},
        },
        finance::{
            data_grid::{DataGrid, DataGridModel, DataGridRowKind, GridColumn},
            depth_bar::{DepthRow, DepthSide},
            gauge::ArcGauge,
            metric::{FeedStatus, FeedStatusPill},
            numeric::NumericText,
            treemap::{TreemapItem, TreemapTone, TreemapView},
        },
        kit::{
            context::UiContext,
            format::{format_compact_volume, format_percent, format_price, format_signed_delta},
            icon::IconName,
            surface::{CanvasRoot, ContentBox, GlassPanel, Separator},
        },
        theme::{ControlSize, Density, MarketColorScheme, TextRole, Theme, ThemeConfig},
    };

    const TREEMAP_LABELS: [&str; 6] = [
        "BTC +2.4%",
        "ETH -0.8%",
        "SOL +5.1%",
        "BNB +1.2%",
        "AVAX -1.9%",
        "LINK 0.0%",
    ];

    type StatusPayload = (AlertTone, SmolStr, SmolStr);

    #[derive(Clone, Copy)]
    struct GallerySignals {
        market: Signal<MarketColorScheme>,
        density: Signal<Density>,
        reduce_motion: Signal<bool>,
        segment: Signal<usize>,
        active_tab: Signal<usize>,
        margin_idx: Signal<Option<usize>>,
        post_only: Signal<CheckState>,
        reduce_only: Signal<bool>,
        progress: Signal<f32>,
        hovered_tile: Signal<Option<usize>>,
        treemap_width: Signal<f32>,
        input_text: Signal<SmolStr>,
        status: Signal<StatusPayload>,
        grid_scroll_y: Signal<f32>,
        grid_selected: Signal<Option<usize>>,
        open_dialog_seq: Signal<u32>,
        dialog_action: Signal<Option<bool>>,
    }

    struct ShellNodes {
        canvas_root: Option<NodeId>,
        left_vp: Option<NodeId>,
        right_vp: Option<NodeId>,
        stats_node: Option<NodeId>,
        active_dialog: Option<(NodeId, NodeId, PopupId)>,
        mounted_theme: (MarketColorScheme, Density),
        last_dialog_seq: u32,
        click_count: u32,
    }

    fn calc_treemap_width(viewport_w: f32) -> f32 {
        (viewport_w - 520.0 - 68.0).clamp(240.0, 900.0).round()
    }

    fn gauge_label(score: u8) -> &'static str {
        match score {
            0..=24 => "Extreme Fear",
            25..=44 => "Fear",
            45..=55 => "Neutral",
            56..=74 => "Greed",
            _ => "Extreme Greed",
        }
    }

    fn clear_children(window: &mut Window, parent: NodeId) {
        let kids: Vec<NodeId> = window.tree.children(parent).collect();
        for c in kids {
            window.remove_node(c);
        }
    }

    fn plain_box(ctx: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
        ctx.mount_box(parent, layout, VisualStyle::default())
    }

    fn mount_section_title(ctx: &mut UiContext<'_>, parent: NodeId, title: &str) {
        ctx.mount_text(
            parent,
            title,
            TextRole::PanelTitle,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
    }

    fn current_theme(rt: &ReactiveRuntime, sigs: GallerySignals) -> Arc<Theme> {
        let market = rt
            .read_untracked(sigs.market)
            .copied()
            .unwrap_or(MarketColorScheme::International);
        let density = rt
            .read_untracked(sigs.density)
            .copied()
            .unwrap_or(Density::Balanced);
        let reduce_motion = rt
            .read_untracked(sigs.reduce_motion)
            .copied()
            .unwrap_or(false);
        Theme::from_config(ThemeConfig {
            market_scheme: market,
            density,
            reduce_motion,
        })
    }

    fn mount_treemap_into(
        ctx: &mut UiContext<'_>,
        slot: NodeId,
        tx: ReactiveTx,
        sigs: GallerySignals,
        width: f32,
        hovered_tile: Option<usize>,
    ) {
        let items = [
            TreemapItem {
                id: "btc".into(),
                title: "BTC".into(),
                subtitle: "+2.4%".into(),
                weight: 46.0,
                tone: TreemapTone::Up,
            },
            TreemapItem {
                id: "eth".into(),
                title: "ETH".into(),
                subtitle: "-0.8%".into(),
                weight: 24.0,
                tone: TreemapTone::Down,
            },
            TreemapItem {
                id: "sol".into(),
                title: "SOL".into(),
                subtitle: "+5.1%".into(),
                weight: 13.0,
                tone: TreemapTone::Up,
            },
            TreemapItem {
                id: "bnb".into(),
                title: "BNB".into(),
                subtitle: "+1.2%".into(),
                weight: 8.0,
                tone: TreemapTone::Up,
            },
            TreemapItem {
                id: "avax".into(),
                title: "AVAX".into(),
                subtitle: "-1.9%".into(),
                weight: 5.0,
                tone: TreemapTone::Down,
            },
            TreemapItem {
                id: "link".into(),
                title: "LINK".into(),
                subtitle: "0.0%".into(),
                weight: 4.0,
                tone: TreemapTone::Flat,
            },
        ];
        TreemapView::new(&items, LogicalSize::new(px(width), px(120.0)))
            .hovered(hovered_tile)
            .mount(
                ctx,
                slot,
                Some(Rc::new(RefCell::new(move |idx| {
                    tx.write(sigs.hovered_tile, idx);
                }))),
            );
    }

    fn mount_grid_into(
        ctx: &mut UiContext<'_>,
        slot: NodeId,
        tx: ReactiveTx,
        sigs: GallerySignals,
        scroll_y: f32,
        selected_row: Option<usize>,
    ) -> std::ops::Range<usize> {
        let mut model = DataGridModel::uniform(50_000, ctx.theme.density.row_height, px(220.0));
        model.scroll_to(px(scroll_y));
        model.selected_row = selected_row;
        let max_y = (model.list.total_height().0 - model.viewport_height.0).max(0.0);
        let cols = vec![
            GridColumn::new("sym", "Instrument", 1.3),
            GridColumn::new("last", "Last Price", 1.0).numeric(),
            GridColumn::new("chg", "24h Chg", 0.9).numeric(),
            GridColumn::new("vol", "Volume", 1.0).numeric(),
        ];
        let tx_click = tx.clone();
        let tx_scroll = tx;
        let grid = DataGrid::new(cols)
            .on_row_click(Some(Rc::new(RefCell::new(move |row| {
                tx_click.write(sigs.grid_selected, Some(row));
                tx_click.write(
                    sigs.status,
                    (
                        AlertTone::Info,
                        format_smolstr!("Selected Row #{row}"),
                        SmolStr::new_static(
                            "50,000-row virtualized DataGrid row selection active.",
                        ),
                    ),
                );
            }))))
            .on_scroll(Some(Rc::new(RefCell::new(move |dy: f32| {
                tx_scroll.update(sigs.grid_scroll_y, move |y: &mut f32| {
                    let next = (*y + dy).clamp(0.0, max_y);
                    let chg = (next - *y).abs() > 0.1;
                    if chg {
                        *y = next;
                    }
                    chg
                });
            }))));
        let (_, range, _) = grid.mount_virtual_with(
            ctx,
            slot,
            &model,
            |_| DataGridRowKind::Cells,
            |ctx, cell, row, col, _| {
                let pal = ctx.theme.palette;
                let price = 94_000.0 + (row % 1000) as f64 * 0.5;
                let chg = ((row % 41) as f64 - 20.0) * 0.15;
                match col {
                    0 => {
                        ctx.mount_text(
                            cell,
                            format_smolstr!("PERP-{row:05}"),
                            TextRole::Label,
                            pal.text_primary,
                            LayoutStyle::default(),
                        );
                    }
                    1 => {
                        NumericText::raw(format_price(price, 2))
                            .dim_trailing_zeros(true)
                            .mount(ctx, cell, LayoutStyle::default().width_percent(1.0));
                    }
                    2 => {
                        NumericText::raw(format_percent(chg, 2, true))
                            .color(ctx.theme.market_color(chg >= 0.0))
                            .mount(ctx, cell, LayoutStyle::default().width_percent(1.0));
                    }
                    _ => {
                        NumericText::raw(format_compact_volume(1_250_000.0 + (row as f64) * 320.0))
                            .mount(ctx, cell, LayoutStyle::default().width_percent(1.0));
                    }
                }
            },
        );
        range
    }

    fn mount_gallery_tree(
        window: &mut Window,
        rt: &mut ReactiveRuntime,
        sigs: GallerySignals,
        shell: &Rc<RefCell<ShellNodes>>,
    ) {
        let (left_scroll, right_scroll) = {
            let sh = shell.borrow();
            (
                sh.left_vp
                    .map_or(LogicalPoint::ZERO, |n| window.scroll.offset(n)),
                sh.right_vp
                    .map_or(LogicalPoint::ZERO, |n| window.scroll.offset(n)),
            )
        };
        let theme = current_theme(rt, sigs);
        let market = *rt.read_untracked(sigs.market).expect("market");
        let density = *rt.read_untracked(sigs.density).expect("density");
        let reduce_motion = *rt.read_untracked(sigs.reduce_motion).expect("rm");
        let segment = *rt.read_untracked(sigs.segment).expect("segment");
        let active_tab = *rt.read_untracked(sigs.active_tab).expect("tab");
        let margin_idx = *rt.read_untracked(sigs.margin_idx).expect("margin");
        let post_only = *rt.read_untracked(sigs.post_only).expect("post_only");
        let reduce_only = *rt.read_untracked(sigs.reduce_only).expect("reduce_only");
        let progress = *rt.read_untracked(sigs.progress).expect("progress");
        let gauge_score = (progress * 100.0).round() as u8;
        let input_text = rt.read_untracked(sigs.input_text).expect("input").clone();
        let (status_tone, status_title, status_detail) =
            rt.read_untracked(sigs.status).expect("status").clone();

        clear_children(window, window.tree.root());
        for sc in window.take_disposed_scopes() {
            rt.dispose_scope(sc);
        }
        window.timeline.set_reduce_motion(reduce_motion);

        let scope: ScopeId = rt.create_scope(None);
        let tx = rt.tx();

        let (
            root,
            left_vp,
            right_vp,
            stats_node,
            rm_switch,
            post_cb,
            ro_switch,
            seg_handle,
            tab_handle,
            tab_panes,
            prog_handle,
            ratio_handle,
            gauge_handle,
            echo_node,
            status_handle,
            treemap_slot,
            treemap_hover_node,
            grid_slot,
            grid_range_node,
        ) = {
            let mut ctx = UiContext::new(window, Arc::clone(&theme));
            let p = ctx.theme.palette;
            let root = CanvasRoot::mount(
                &mut ctx,
                LayoutStyle::default()
                    .column()
                    .padding(LogicalEdges::all(px(14.0)))
                    .gap(px(0.0), px(12.0)),
            );

            let header = GlassPanel::new()
                .layout(
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .justify_between()
                        .padding(LogicalEdges::xy(px(14.0), px(10.0)))
                        .gap(px(12.0), px(0.0)),
                )
                .mount(&mut ctx, root);

            let title_group = plain_box(
                &mut ctx,
                header,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(10.0), px(0.0)),
            );
            ctx.mount_text(
                title_group,
                "Kytrix UI Kit Gallery",
                TextRole::Heading,
                p.text_primary,
                LayoutStyle::default(),
            );
            FeedStatusPill::new(FeedStatus::Connected {
                latency_ms: 8,
                hz: 144,
            })
            .mount(&mut ctx, title_group);
            let stats_node = ctx.mount_text(
                title_group,
                "WGPU Live",
                TextRole::Meta,
                p.text_muted,
                LayoutStyle::default(),
            );

            let header_controls = plain_box(
                &mut ctx,
                header,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(10.0), px(0.0)),
            );
            let tx_mkt = tx.clone();
            SegmentedControl::new(
                vec![
                    SegmentedOption::new("intl", "Intl"),
                    SegmentedOption::new("asia", "Asia"),
                ],
                usize::from(market == MarketColorScheme::Asia),
            )
            .mount_with(&mut ctx, header_controls, move |idx| {
                let next = if idx == 0 {
                    MarketColorScheme::International
                } else {
                    MarketColorScheme::Asia
                };
                let name = if idx == 0 {
                    "International (Green Up)"
                } else {
                    "Asia (Red Up)"
                };
                tx_mkt.write(sigs.market, next);
                tx_mkt.write(
                    sigs.status,
                    (
                        AlertTone::Info,
                        format_smolstr!("Market Scheme: {name}"),
                        SmolStr::new_static(
                            "Market colors updated across all controls and charts.",
                        ),
                    ),
                );
            });

            let tx_den = tx.clone();
            SegmentedControl::new(
                vec![
                    SegmentedOption::new("compact", "Compact"),
                    SegmentedOption::new("balanced", "Balanced"),
                    SegmentedOption::new("comfy", "Comfy"),
                ],
                density as usize,
            )
            .mount_with(&mut ctx, header_controls, move |idx| {
                let den = [Density::Compact, Density::Balanced, Density::Comfortable][idx.min(2)];
                tx_den.write(sigs.density, den);
                tx_den.write(
                    sigs.status,
                    (
                        AlertTone::Info,
                        format_smolstr!("Density: {den:?}"),
                        SmolStr::new_static(
                            "Row heights, control sizes, and font metrics updated.",
                        ),
                    ),
                );
            });

            let tx_rm = tx.clone();
            let rm_switch = Switch::new(reduce_motion)
                .label("Reduce Motion")
                .mount_with(&mut ctx, header_controls, move || {
                    let tx_st = tx_rm.clone();
                    tx_rm.update(sigs.reduce_motion, move |en| {
                        *en = !*en;
                        let on = *en;
                        tx_st.write(
                            sigs.status,
                            (
                                AlertTone::Info,
                                format_smolstr!("Reduce Motion: {}", if on { "ON" } else { "OFF" }),
                                SmolStr::new_static(
                                    "Animation timeline reduced-motion gate toggled in-place.",
                                ),
                            ),
                        );
                        true
                    });
                });

            let tx_dlg = tx.clone();
            Button::new("Open Dialog")
                .tone(ButtonTone::Primary)
                .leading_icon(IconName::Activity)
                .mount_with(&mut ctx, header_controls, move || {
                    tx_dlg.update(sigs.open_dialog_seq, |n| {
                        *n = n.wrapping_add(1);
                        true
                    });
                });

            let body = plain_box(
                &mut ctx,
                root,
                LayoutStyle::default()
                    .row()
                    .flex_grow(1.0)
                    .width_percent(1.0)
                    .min_height(px(0.0))
                    .gap(px(12.0), px(0.0)),
            );

            let left_panel = GlassPanel::new()
                .layout(
                    LayoutStyle::default()
                        .column()
                        .width(px(520.0))
                        .height_percent(1.0)
                        .min_height(px(0.0))
                        .padding(LogicalEdges::all(px(12.0))),
                )
                .mount(&mut ctx, body);
            let (_, left_vp) = ScrollArea::new().mount(&mut ctx, left_panel);
            if let Some(sc) = ctx.window.scroll.get_mut(left_vp) {
                sc.offset = left_scroll;
            }
            let left = plain_box(
                &mut ctx,
                left_vp,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(10.0)),
            );

            mount_section_title(&mut ctx, left, "Buttons & Interactive Motion");
            let btn_row = plain_box(
                &mut ctx,
                left,
                LayoutStyle::default()
                    .row()
                    .wrap()
                    .width_percent(1.0)
                    .gap(px(6.0), px(6.0)),
            );
            for (label, tone, icon) in [
                ("Primary", ButtonTone::Primary, Some(IconName::Activity)),
                ("Default", ButtonTone::Default, None),
                ("Secondary", ButtonTone::Secondary, None),
                ("Ghost", ButtonTone::Ghost, None),
                ("Buy BTC", ButtonTone::Buy, Some(IconName::ArrowUp)),
                ("Sell BTC", ButtonTone::Sell, Some(IconName::ArrowDown)),
                ("Danger", ButtonTone::Danger, Some(IconName::AlertTriangle)),
            ] {
                let tx_b = tx.clone();
                let sh_b = Rc::clone(shell);
                let mut b = Button::new(label).tone(tone);
                if let Some(ic) = icon {
                    b = b.leading_icon(ic);
                }
                b.mount_with(&mut ctx, btn_row, move || {
                    let n = {
                        let mut sh = sh_b.borrow_mut();
                        sh.click_count += 1;
                        sh.click_count
                    };
                    let alert = match tone {
                        ButtonTone::Buy | ButtonTone::Primary => AlertTone::Success,
                        ButtonTone::Sell | ButtonTone::Danger => AlertTone::Danger,
                        _ => AlertTone::Info,
                    };
                    tx_b.write(
                        sigs.status,
                        (
                            alert,
                            format_smolstr!("Clicked {label} (#{n})"),
                            SmolStr::new_static(
                                "Retained hover/press spring preserved; zero sibling reset.",
                            ),
                        ),
                    );
                });
            }
            Button::new("Disabled")
                .disabled(true)
                .mount(&mut ctx, btn_row);
            let tx_ic = tx.clone();
            IconButton::new(IconName::Settings, "Settings")
                .tone(ButtonTone::Default)
                .size(ControlSize::Sm)
                .mount_with(&mut ctx, btn_row, move || {
                    tx_ic.write(
                        sigs.status,
                        (
                            AlertTone::Info,
                            SmolStr::new_static("IconButton Activated"),
                            SmolStr::new_static("Monochrome white-matte icon tinting active."),
                        ),
                    );
                });

            Separator::horizontal().mount(&mut ctx, left);
            mount_section_title(&mut ctx, left, "Toggles, Select & Tabs");

            let toggle_row = plain_box(
                &mut ctx,
                left,
                LayoutStyle::default()
                    .row()
                    .wrap()
                    .align_center()
                    .width_percent(1.0)
                    .gap(px(14.0), px(8.0)),
            );
            let tx_cb = tx.clone();
            let post_cb = Checkbox::new("Post Only (3-state)", post_only).mount_with(
                &mut ctx,
                toggle_row,
                move || {
                    let tx_st = tx_cb.clone();
                    tx_cb.update(sigs.post_only, move |st| {
                        *st = match *st {
                            CheckState::Unchecked => CheckState::Indeterminate,
                            CheckState::Indeterminate => CheckState::Checked,
                            CheckState::Checked => CheckState::Unchecked,
                        };
                        let next = *st;
                        tx_st.write(
                            sigs.status,
                            (
                                AlertTone::Info,
                                format_smolstr!("Checkbox: {next:?}"),
                                SmolStr::new_static("In-place tri-state update via Signal Effect."),
                            ),
                        );
                        true
                    });
                },
            );
            Checkbox::new("Disabled", CheckState::Unchecked)
                .disabled(true)
                .mount_with(&mut ctx, toggle_row, || {});
            let tx_sw = tx.clone();
            let ro_switch = Switch::new(reduce_only).label("Reduce Only").mount_with(
                &mut ctx,
                toggle_row,
                move || {
                    let tx_st = tx_sw.clone();
                    tx_sw.update(sigs.reduce_only, move |on| {
                        *on = !*on;
                        let v = *on;
                        tx_st.write(
                            sigs.status,
                            (
                                AlertTone::Info,
                                format_smolstr!("Reduce Only: {}", if v { "ON" } else { "OFF" }),
                                SmolStr::new_static(
                                    "Spring thumb slide & Oklab track fade without DOM rebuild.",
                                ),
                            ),
                        );
                        true
                    });
                },
            );

            let sel_row = plain_box(
                &mut ctx,
                left,
                LayoutStyle::default()
                    .row()
                    .wrap()
                    .align_center()
                    .width_percent(1.0)
                    .gap(px(10.0), px(8.0)),
            );
            let tx_seg = tx.clone();
            let seg_handle = SegmentedControl::new(
                vec![
                    SegmentedOption::new("spot", "Spot"),
                    SegmentedOption::new("perp", "Perp"),
                    SegmentedOption::new("opt", "Options"),
                ],
                segment,
            )
            .mount_with(&mut ctx, sel_row, move |idx| {
                let lbl = ["Spot", "Perp", "Options"][idx.min(2)];
                tx_seg.write(sigs.segment, idx);
                tx_seg.write(
                    sigs.status,
                    (
                        AlertTone::Info,
                        format_smolstr!("Instrument: {lbl}"),
                        SmolStr::new_static("Segmented control updated in-place via Signal."),
                    ),
                );
            });

            let tx_sel = tx.clone();
            Select::new(
                vec![
                    SelectOption::new("cross", "Cross Margin").meta("20x"),
                    SelectOption::new("iso", "Isolated Margin").meta("10x"),
                    SelectOption::new("pm", "Portfolio Margin").meta("50x"),
                ],
                margin_idx,
            )
            .width(px(210.0))
            .mount_with(&mut ctx, sel_row, move |idx| {
                let lbl = ["Cross Margin", "Isolated Margin", "Portfolio Margin"][idx.min(2)];
                tx_sel.write(sigs.margin_idx, Some(idx));
                tx_sel.write(
                    sigs.status,
                    (
                        AlertTone::Success,
                        format_smolstr!("Select: {lbl}"),
                        SmolStr::new_static(
                            "Dropdown popup anchored & dismissed with in-place animation.",
                        ),
                    ),
                );
            });

            let tx_tab = tx.clone();
            let tab_handle = TabBar::new(
                vec![
                    TabItem::new("ov", "Overview"),
                    TabItem::new("fb", "Feedback"),
                    TabItem::new("md", "Markdown"),
                ],
                active_tab,
            )
            .style(TabStyle::Underline)
            .mount_with(&mut ctx, left, move |idx| {
                tx_tab.write(sigs.active_tab, idx);
            });

            let tab_card = ContentBox::new()
                .layout(
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .padding(LogicalEdges::all(px(10.0)))
                        .gap(px(0.0), px(8.0)),
                )
                .mount(&mut ctx, left);

            let pane_layout = |vis: bool| {
                let l = LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(8.0));
                if vis { l } else { l.display_none() }
            };

            let pane_ov = plain_box(&mut ctx, tab_card, pane_layout(active_tab == 0));
            let badges = plain_box(
                &mut ctx,
                pane_ov,
                LayoutStyle::default()
                    .row()
                    .wrap()
                    .align_center()
                    .gap(px(6.0), px(6.0)),
            );
            for (lbl, tone, dot) in [
                ("LIVE", BadgeTone::Up, true),
                ("SHORT", BadgeTone::Down, false),
                ("PRO", BadgeTone::Accent, false),
                ("WARN", BadgeTone::Warning, false),
                ("INFO", BadgeTone::Info, false),
                ("ERR", BadgeTone::Danger, false),
                ("META", BadgeTone::Neutral, false),
            ] {
                Badge::new(lbl)
                    .tone(tone)
                    .live_dot(dot)
                    .mount(&mut ctx, badges);
            }
            Spinner::new(px(16.0)).mount(&mut ctx, badges);

            let prog_row = plain_box(
                &mut ctx,
                pane_ov,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(8.0), px(0.0)),
            );
            let tx_dec = tx.clone();
            Button::new("-10%")
                .size(ControlSize::Xs)
                .mount_with(&mut ctx, prog_row, move || {
                    tx_dec.update(sigs.progress, |v| {
                        let next = (*v - 0.1).clamp(0.0, 1.0);
                        let chg = (next - *v).abs() > 1e-4;
                        *v = next;
                        chg
                    });
                });
            let bar_wrap = plain_box(
                &mut ctx,
                prog_row,
                LayoutStyle::default().column().flex_grow(1.0),
            );
            let prog_handle = ProgressBar::new(progress)
                .height(px(6.0))
                .tone(BadgeTone::Up)
                .mount(&mut ctx, bar_wrap);
            let tx_inc = tx.clone();
            Button::new("+10%")
                .size(ControlSize::Xs)
                .mount_with(&mut ctx, prog_row, move || {
                    tx_inc.update(sigs.progress, |v| {
                        let next = (*v + 0.1).clamp(0.0, 1.0);
                        let chg = (next - *v).abs() > 1e-4;
                        *v = next;
                        chg
                    });
                });
            let ratio_handle = RatioBar::new(progress).mount(&mut ctx, pane_ov);

            let pane_fb = plain_box(&mut ctx, tab_card, pane_layout(active_tab == 1));
            AlertBanner::new("Order Engine Connected", AlertTone::Success)
                .detail("Zero-copy WGPU frame pacing active.")
                .mount(&mut ctx, pane_fb);
            AlertBanner::new("Margin Ratio Approaching Threshold", AlertTone::Warning)
                .detail("Maintenance margin at 74.2%.")
                .mount(&mut ctx, pane_fb);
            AlertBanner::new("Simulated Reject Notice", AlertTone::Danger)
                .detail("Post-only order would cross the book.")
                .mount(&mut ctx, pane_fb);

            let pane_md = plain_box(&mut ctx, tab_card, pane_layout(active_tab == 2));
            MarkdownView::new(
                "### Market Snapshot\n- **BTC-USDT** `94,284.50` (+2.34%)\n  - Funding: *0.0100%* every 8h\n- 中文与 Emoji 混排验证 🚀",
            )
            .mount(&mut ctx, pane_md);

            Separator::horizontal().mount(&mut ctx, left);
            mount_section_title(&mut ctx, left, "TextInput & Live IME / Clipboard");
            let input_row = plain_box(
                &mut ctx,
                left,
                LayoutStyle::default()
                    .row()
                    .wrap()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(8.0), px(8.0)),
            );
            let echo_node = ctx.mount_text(
                left,
                format_smolstr!("Editor value: {input_text}"),
                TextRole::Meta,
                p.text_secondary,
                LayoutStyle::default(),
            );
            let tx_chg = tx.clone();
            let tx_sub = tx.clone();
            TextInput::new(input_text)
                .placeholder("Type English or 中文 (Ctrl+C/V/Z)...")
                .leading_icon(IconName::Search)
                .width(px(300.0))
                .mount_with(
                    &mut ctx,
                    input_row,
                    move |next| {
                        tx_chg.write(sigs.input_text, next);
                    },
                    move |val| {
                        tx_sub.write(
                            sigs.status,
                            (
                                AlertTone::Success,
                                format_smolstr!("Submitted: {val}"),
                                SmolStr::new_static(
                                    "Enter key submit callback fired without dropping focus.",
                                ),
                            ),
                        );
                    },
                );
            TextInput::new("Invalid qty")
                .invalid(true)
                .width(px(140.0))
                .mount(&mut ctx, input_row);

            let status_handle = AlertBanner::new(status_title, status_tone)
                .detail(status_detail)
                .mount(&mut ctx, left);

            let right_panel = GlassPanel::new()
                .layout(
                    LayoutStyle::default()
                        .column()
                        .flex_grow(1.0)
                        .height_percent(1.0)
                        .min_width(px(0.0))
                        .min_height(px(0.0))
                        .padding(LogicalEdges::all(px(12.0))),
                )
                .mount(&mut ctx, body);
            let (_, right_vp) = ScrollArea::new().mount(&mut ctx, right_panel);
            if let Some(sc) = ctx.window.scroll.get_mut(right_vp) {
                sc.offset = right_scroll;
            }
            let right = plain_box(
                &mut ctx,
                right_vp,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(10.0)),
            );

            mount_section_title(&mut ctx, right, "Financial Telemetry & Order Book");
            let kpi_row = plain_box(
                &mut ctx,
                right,
                LayoutStyle::default()
                    .row()
                    .wrap()
                    .width_percent(1.0)
                    .align_center()
                    .gap(px(16.0), px(6.0)),
            );
            NumericText::raw(format_price(94_284.50, 2))
                .role(TextRole::Kpi)
                .unit("USDT")
                .dim_trailing_zeros(true)
                .mount(&mut ctx, kpi_row, LayoutStyle::default());
            NumericText::raw(format_signed_delta(2_154.25, 2))
                .color(p.market_up)
                .mount(&mut ctx, kpi_row, LayoutStyle::default());
            NumericText::raw(format_percent(2.34, 2, true))
                .color(p.market_up)
                .mount(&mut ctx, kpi_row, LayoutStyle::default());
            NumericText::raw(format_compact_volume(4_820_000_000.0))
                .unit("24h Vol")
                .mount(&mut ctx, kpi_row, LayoutStyle::default());

            let mid_row = plain_box(
                &mut ctx,
                right,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .gap(px(12.0), px(0.0)),
            );
            let book_col = plain_box(
                &mut ctx,
                mid_row,
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .min_width(px(0.0))
                    .gap(px(0.0), px(2.0)),
            );
            for (px_s, sz, tot, fill) in [
                ("94,287.0", "2.15", "18.42", 0.92),
                ("94,286.5", "3.40", "16.27", 0.78),
                ("94,286.0", "5.12", "12.87", 0.61),
                ("94,285.5", "4.82", "7.75", 0.38),
            ] {
                DepthRow::new(px_s, sz, tot, fill, DepthSide::Ask).mount(&mut ctx, book_col);
            }
            Separator::horizontal().mount(&mut ctx, book_col);
            for (px_s, sz, tot, fill) in [
                ("94,284.5", "6.14", "6.14", 0.34),
                ("94,284.0", "4.90", "11.04", 0.58),
                ("94,283.5", "3.72", "14.76", 0.77),
                ("94,283.0", "5.88", "20.64", 0.96),
            ] {
                DepthRow::new(px_s, sz, tot, fill, DepthSide::Bid).mount(&mut ctx, book_col);
            }

            let gauge_col = plain_box(
                &mut ctx,
                mid_row,
                LayoutStyle::default()
                    .column()
                    .align_center()
                    .justify_center()
                    .width(px(196.0))
                    .flex_shrink(0.0),
            );
            let bands = [p.danger, p.warning, p.text_muted, p.info, p.market_up];
            let gauge_handle = ArcGauge::new(
                gauge_score,
                gauge_label(gauge_score),
                px(188.0),
                px(118.0),
                bands,
            )
            .mount(&mut ctx, gauge_col);

            Separator::horizontal().mount(&mut ctx, right);
            let tm_hdr = plain_box(
                &mut ctx,
                right,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .justify_between()
                    .align_center(),
            );
            mount_section_title(&mut ctx, tm_hdr, "Treemap (Hover Tiles)");
            let treemap_hover_node = ctx.mount_text(
                tm_hdr,
                "Hover any tile",
                TextRole::Meta,
                p.text_secondary,
                LayoutStyle::default(),
            );
            let treemap_slot = plain_box(
                &mut ctx,
                right,
                LayoutStyle::default().column().width_percent(1.0),
            );

            Separator::horizontal().mount(&mut ctx, right);
            let grid_hdr = plain_box(
                &mut ctx,
                right,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .justify_between()
                    .align_center(),
            );
            mount_section_title(
                &mut ctx,
                grid_hdr,
                "Virtual DataGrid (50,000 Rows — Wheel Scroll & Click)",
            );
            let grid_slot = plain_box(
                &mut ctx,
                right,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .height(px(250.0)),
            );
            let grid_range_node = ctx.mount_text(
                grid_hdr,
                "Rows 0..10 / 50,000",
                TextRole::Meta,
                p.text_secondary,
                LayoutStyle::default(),
            );

            (
                root,
                left_vp,
                right_vp,
                stats_node,
                rm_switch,
                post_cb,
                ro_switch,
                seg_handle,
                tab_handle,
                [pane_ov, pane_fb, pane_md],
                prog_handle,
                ratio_handle,
                gauge_handle,
                echo_node,
                status_handle,
                treemap_slot,
                treemap_hover_node,
                grid_slot,
                grid_range_node,
            )
        };

        window.bind_scope(root, scope);

        {
            let mut sh = shell.borrow_mut();
            sh.canvas_root = Some(root);
            sh.left_vp = Some(left_vp);
            sh.right_vp = Some(right_vp);
            sh.stats_node = Some(stats_node);
            sh.active_dialog = None;
            sh.mounted_theme = (market, density);
        }

        let th_rm = Arc::clone(&theme);
        let mut rm_sw = rm_switch;
        rt.create_effect(window, Some(scope), move |rt, win| {
            let on = *rt.read(sigs.reduce_motion).expect("rm");
            win.timeline.set_reduce_motion(on);
            rm_sw.set_checked(win, on, &th_rm);
        });

        let th_cb = Arc::clone(&theme);
        let mut cb_h = post_cb;
        rt.create_effect(window, Some(scope), move |rt, win| {
            let st = *rt.read(sigs.post_only).expect("post_only");
            cb_h.set_state(win, st, &th_cb);
        });

        let th_ro = Arc::clone(&theme);
        let mut ro_sw = ro_switch;
        rt.create_effect(window, Some(scope), move |rt, win| {
            let on = *rt.read(sigs.reduce_only).expect("reduce_only");
            ro_sw.set_checked(win, on, &th_ro);
        });

        let th_seg = Arc::clone(&theme);
        let mut seg_h = seg_handle;
        rt.create_effect(window, Some(scope), move |rt, win| {
            let idx = *rt.read(sigs.segment).expect("segment");
            seg_h.set_selected(win, idx, &th_seg);
        });

        let th_tab = Arc::clone(&theme);
        let mut tab_h = tab_handle;
        let last_tab = Cell::new(active_tab);
        rt.create_effect(window, Some(scope), move |rt, win| {
            let idx = (*rt.read(sigs.active_tab).expect("tab")).min(2);
            tab_h.set_active(win, idx, &th_tab);
            let prev = last_tab.replace(idx);
            if prev != idx {
                let show = Rc::new(
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .gap(px(0.0), px(8.0)),
                );
                let hide = Rc::new(
                    LayoutStyle::default()
                        .column()
                        .width_percent(1.0)
                        .gap(px(0.0), px(8.0))
                        .display_none(),
                );
                let _ = win.tree.set_layout_style(tab_panes[prev], hide);
                let _ = win.tree.set_layout_style(tab_panes[idx], show);
            }
        });

        let th_pr = Arc::clone(&theme);
        let mut prog_h = prog_handle;
        let mut ratio_h = ratio_handle;
        let mut gauge_h = gauge_handle;
        rt.create_effect(window, Some(scope), move |rt, win| {
            let v = *rt.read(sigs.progress).expect("progress");
            let score = (v * 100.0).round().clamp(0.0, 100.0) as u8;
            prog_h.set_value(win, v);
            ratio_h.set_ratio(win, v);
            gauge_h.set_score(win, score, gauge_label(score), &th_pr);
        });

        rt.create_effect(window, Some(scope), move |rt, win| {
            let txt = rt.read(sigs.input_text).expect("input").clone();
            if win.tree.is_alive(echo_node)
                && win
                    .texts
                    .set_plain(echo_node, format_smolstr!("Editor value: {txt}"))
            {
                win.tree
                    .mark_dirty(echo_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
            }
        });

        let th_st = Arc::clone(&theme);
        let mut st_h = status_handle;
        rt.create_effect(window, Some(scope), move |rt, win| {
            let (tone, title, detail) = rt.read(sigs.status).expect("status").clone();
            st_h.set_content(win, tone, title, Some(detail), &th_st);
        });

        let th_tm = Arc::clone(&theme);
        let tx_tm = tx.clone();
        rt.create_effect(window, Some(scope), move |rt, win| {
            let w = *rt.read(sigs.treemap_width).expect("tm_w");
            let hov = *rt.read(sigs.hovered_tile).expect("tm_hov");
            if win.tree.is_alive(treemap_hover_node) {
                let lbl = hov
                    .and_then(|i| TREEMAP_LABELS.get(i).copied())
                    .unwrap_or("Hover any tile");
                if win.texts.set_plain(treemap_hover_node, lbl) {
                    win.tree
                        .mark_dirty(treemap_hover_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                }
            }
            if win.tree.is_alive(treemap_slot) {
                clear_children(win, treemap_slot);
                let mut ctx = UiContext::new(win, Arc::clone(&th_tm));
                mount_treemap_into(&mut ctx, treemap_slot, tx_tm.clone(), sigs, w, hov);
            }
        });

        let th_gr = Arc::clone(&theme);
        let tx_gr = tx;
        rt.create_effect(window, Some(scope), move |rt, win| {
            let sy = *rt.read(sigs.grid_scroll_y).expect("grid_y");
            let sel = *rt.read(sigs.grid_selected).expect("grid_sel");
            if win.tree.is_alive(grid_slot) {
                clear_children(win, grid_slot);
                let range = {
                    let mut ctx = UiContext::new(win, Arc::clone(&th_gr));
                    mount_grid_into(&mut ctx, grid_slot, tx_gr.clone(), sigs, sy, sel)
                };
                if win.tree.is_alive(grid_range_node)
                    && win.texts.set_plain(
                        grid_range_node,
                        format_smolstr!("Rows {}..{} / 50,000", range.start, range.end),
                    )
                {
                    win.tree
                        .mark_dirty(grid_range_node, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                }
            }
        });
    }

    fn dismiss_dialog(
        window: &mut Window,
        rt: &mut ReactiveRuntime,
        sigs: GallerySignals,
        shell: &Rc<RefCell<ShellNodes>>,
        confirmed: bool,
    ) {
        let act = shell.borrow_mut().active_dialog.take();
        if let Some((sc, mo, id)) = act {
            let theme = current_theme(rt, sigs);
            Dialog::dismiss(window, sc, Some(mo), id, &theme);
            let msg = if confirmed {
                (
                    AlertTone::Success,
                    SmolStr::new_static("Dialog Confirmed"),
                    SmolStr::new_static(
                        "Modal dismissed with exit animation and focus trap released.",
                    ),
                )
            } else {
                (
                    AlertTone::Info,
                    SmolStr::new_static("Dialog Cancelled"),
                    SmolStr::new_static("Modal dismissed cleanly without confirming."),
                )
            };
            rt.write(sigs.status, msg);
        }
    }

    fn open_dialog(
        window: &mut Window,
        rt: &ReactiveRuntime,
        sigs: GallerySignals,
        shell: &Rc<RefCell<ShellNodes>>,
    ) {
        let root = {
            let sh = shell.borrow();
            if sh.active_dialog.is_some() {
                return;
            }
            let Some(r) = sh.canvas_root else {
                return;
            };
            r
        };
        let theme = current_theme(rt, sigs);
        let tx_cf = rt.tx();
        let tx_cn = rt.tx();
        let tx_esc = rt.tx();
        let sh_dis = Rc::clone(shell);
        let th_dis = Arc::clone(&theme);
        let mut ctx = UiContext::new(window, theme);
        let (scrim, body, pid) = Dialog::new("Confirm Live Order")
            .description(
                "Verify glass overlay backdrop blur, focus trapping (Tab), Esc dismiss, and scrim click.",
            )
            .confirm_label("Confirm Order", ButtonTone::Buy)
            .mount_with(
                &mut ctx,
                root,
                move || tx_cf.write(sigs.dialog_action, Some(true)),
                move || tx_cn.write(sigs.dialog_action, Some(false)),
                Some(Box::new(move |_, win| {
                    if let Some((sc, mo, id)) = sh_dis.borrow_mut().active_dialog.take() {
                        Dialog::dismiss(win, sc, Some(mo), id, &th_dis);
                        tx_esc.write(
                            sigs.status,
                            (
                                AlertTone::Info,
                                SmolStr::new_static("Dialog Dismissed (Esc)"),
                                SmolStr::new_static("Escape key closed modal with exit animation."),
                            ),
                        );
                    }
                })),
            );
        let modal = ctx.window.tree.parent(body).unwrap_or(scrim);
        shell.borrow_mut().active_dialog = Some((scrim, modal, pid));
    }

    let dispatcher = Dispatcher::new();
    let event_loop = Win32EventLoop::new(dispatcher)?;
    let mut os_window = Win32Window::create(&WindowConfig {
        title: String::from("Kytrix UI Kit — Interactive Visual Acceptance Gallery"),
        size: LogicalSize::new(px(1280.0), px(820.0)),
        min_size: Some(LogicalSize::new(px(840.0), px(560.0))),
        max_size: None,
        resizable: true,
        borderless_chrome: false,
    })?;
    os_window.set_dark_mode(true);

    let mut renderer = WgpuRenderer::new_for_window(&os_window, WgpuBackendMode::Auto, true)?;
    let mut app = App::new();
    let win_id = app.create_window(
        "Kytrix UI Kit Gallery",
        os_window.size(),
        os_window.scale_factor(),
    );
    if let Some(w) = app.window_mut(win_id) {
        w.set_clipboard(Box::new(Win32Clipboard::new(os_window.hwnd())));
    }

    let sigs = {
        let rt = &mut app.reactive;
        GallerySignals {
            market: rt.create_signal(MarketColorScheme::International),
            density: rt.create_signal(Density::Balanced),
            reduce_motion: rt.create_signal(false),
            segment: rt.create_signal(1usize),
            active_tab: rt.create_signal(0usize),
            margin_idx: rt.create_signal(Some(0usize)),
            post_only: rt.create_signal(CheckState::Checked),
            reduce_only: rt.create_signal(true),
            progress: rt.create_signal(0.68f32),
            hovered_tile: rt.create_signal(None),
            treemap_width: rt.create_signal(calc_treemap_width(os_window.size().width.0)),
            input_text: rt.create_signal(SmolStr::new_static("BTC-USDT-PERP")),
            status: rt.create_signal((
                AlertTone::Info,
                SmolStr::new_static("Interactive Gallery Ready"),
                SmolStr::new_static(
                    "Fine-grained Signal effects active: Spinner & transitions never reset on sibling updates.",
                ),
            )),
            grid_scroll_y: rt.create_signal(0.0f32),
            grid_selected: rt.create_signal(None),
            open_dialog_seq: rt.create_signal(0u32),
            dialog_action: rt.create_signal(None),
        }
    };

    let shell = Rc::new(RefCell::new(ShellNodes {
        canvas_root: None,
        left_vp: None,
        right_vp: None,
        stats_node: None,
        active_dialog: None,
        mounted_theme: (MarketColorScheme::International, Density::Balanced),
        last_dialog_seq: 0,
        click_count: 0,
    }));

    let mut pacer = FramePacer::new(os_window.refresh_rate_hz());
    let start = Instant::now();
    let mut last_tick = start;
    let mut last_cursor = Cursor::Default;

    if let Some((w, rt)) = app.window_and_reactive_mut(win_id) {
        mount_gallery_tree(w, rt, sigs, &shell);
    }

    loop {
        let alive = os_window.pump_with_live_resize(&event_loop, |size, scale| {
            let pw = (size.width.value() * scale.value()).round().max(1.0) as u32;
            let ph = (size.height.value() * scale.value()).round().max(1.0) as u32;
            renderer.resize(pw, ph);
            let now_s = start.elapsed().as_secs_f64();
            if let Some((w, rt)) = app.window_and_reactive_mut(win_id) {
                w.set_clock(now_s);
                w.resize(size, scale);
                let next_w = calc_treemap_width(size.width.0);
                if rt
                    .read_untracked(sigs.treemap_width)
                    .is_some_and(|&cur| (next_w - cur).abs() >= 4.0)
                {
                    rt.write(sigs.treemap_width, next_w);
                }
            }
            let _ = app.step_window_with(win_id, now_s, 0.0, &mut renderer);
        });
        if !alive || os_window.close_requested() {
            break;
        }

        let inputs = os_window.drain_inputs();
        let input_now_s = start.elapsed().as_secs_f64();
        if let Some((w, rt)) = app.window_and_reactive_mut(win_id) {
            w.set_clock(input_now_s);
            for input in &inputs {
                if let InputKind::WindowResized { size, scale } = input {
                    w.resize(*size, *scale);
                    let pw = (size.width.value() * scale.value()).round().max(1.0) as u32;
                    let ph = (size.height.value() * scale.value()).round().max(1.0) as u32;
                    renderer.resize(pw, ph);
                    let next_w = calc_treemap_width(size.width.0);
                    if rt
                        .read_untracked(sigs.treemap_width)
                        .is_some_and(|&cur| (next_w - cur).abs() >= 4.0)
                    {
                        rt.write(sigs.treemap_width, next_w);
                    }
                } else if let InputKind::WindowScaleChanged { scale } = input {
                    w.resize(os_window.size(), *scale);
                }
                let out = w.handle_input(input);
                if matches!(
                    input,
                    InputKind::PointerMove { .. }
                        | InputKind::PointerEnter { .. }
                        | InputKind::PointerDown { .. }
                        | InputKind::PointerUp { .. }
                ) {
                    last_cursor = out.cursor;
                }
            }

            rt.drain_tx();

            let next_theme = (
                *rt.read_untracked(sigs.market).expect("market"),
                *rt.read_untracked(sigs.density).expect("density"),
            );
            if shell.borrow().mounted_theme != next_theme {
                mount_gallery_tree(w, rt, sigs, &shell);
            }

            let dlg_action = rt.read_untracked(sigs.dialog_action).copied().flatten();
            if let Some(confirmed) = dlg_action {
                rt.write(sigs.dialog_action, None);
                dismiss_dialog(w, rt, sigs, &shell, confirmed);
            }

            let dlg_seq = *rt.read_untracked(sigs.open_dialog_seq).expect("dlg_seq");
            if shell.borrow().last_dialog_seq != dlg_seq {
                shell.borrow_mut().last_dialog_seq = dlg_seq;
                open_dialog(w, rt, sigs, &shell);
            }
        }

        let now = Instant::now();
        let dt_s = now.saturating_duration_since(last_tick).as_secs_f64();
        last_tick = now;

        let now_s = start.elapsed().as_secs_f64();
        let outcome = app.step_window_with(win_id, now_s, dt_s, &mut renderer)?;
        if !outcome.idle {
            pacer.record_rendered(now_s, dt_s * 1000.0);
            if outcome.did_paint
                && let (Some(sn), Some(w)) = (shell.borrow().stats_node, app.window_mut(win_id))
                && w.tree.is_alive(sn)
            {
                let s = outcome.render_stats;
                let txt = format_smolstr!(
                    "{} | {} draws | {} quads | {} glyphs",
                    s.backend_name,
                    s.draw_calls,
                    s.solid_quads + s.effect_quads,
                    s.glyph_quads
                );
                if w.texts.set_plain(sn, txt) {
                    w.tree
                        .mark_dirty(sn, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                }
            }
        }

        if let Some(w) = app.window(win_id) {
            os_window.set_cursor(last_cursor);
            os_window.sync_ime_state(w.focused_editor_ime_snapshot().as_ref());
        }

        let needs_work = app.window_needs_work(win_id);
        let now_after = start.elapsed().as_secs_f64();
        if let Some(deadline) = pacer.next_deadline_s(now_after, !outcome.idle || needs_work) {
            let sleep_ms = ((deadline - now_after) * 1000.0).clamp(1.0, 16.0);
            event_loop.wait_for_events(Some(sleep_ms));
        } else {
            event_loop.wait_for_events(Some(250.0));
        }
    }

    Ok(())
}

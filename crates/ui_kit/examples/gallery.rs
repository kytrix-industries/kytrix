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
    use std::{cell::RefCell, rc::Rc, sync::Arc, time::Instant};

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

    struct GalleryState {
        market: MarketColorScheme,
        density: Density,
        reduce_motion: bool,
        segment: usize,
        active_tab: usize,
        margin_idx: Option<usize>,
        post_only: CheckState,
        reduce_only: bool,
        progress: f32,
        gauge_score: u8,
        hovered_tile: Option<usize>,
        treemap_width: f32,
        input_text: SmolStr,
        status_title: SmolStr,
        status_detail: SmolStr,
        status_tone: AlertTone,
        click_count: u32,
        grid_model: DataGridModel,
        open_dialog_req: bool,
        pending_dialog_action: Option<bool>,
        active_dialog: Option<(NodeId, NodeId, PopupId)>,
        canvas_root: Option<NodeId>,
        left_vp: Option<NodeId>,
        right_vp: Option<NodeId>,
        echo_node: Option<NodeId>,
        stats_node: Option<NodeId>,
        status_slot: Option<NodeId>,
        treemap_slot: Option<NodeId>,
        treemap_hover_node: Option<NodeId>,
        grid_slot: Option<NodeId>,
        grid_range_node: Option<NodeId>,
        dirty: bool,
        status_dirty: bool,
        treemap_dirty: bool,
        grid_dirty: bool,
    }

    impl GalleryState {
        fn new(initial_w: f32) -> Self {
            let theme = Theme::dark();
            Self {
                market: MarketColorScheme::International,
                density: Density::Balanced,
                reduce_motion: false,
                segment: 1,
                active_tab: 0,
                margin_idx: Some(0),
                post_only: CheckState::Checked,
                reduce_only: true,
                progress: 0.68,
                gauge_score: 68,
                hovered_tile: None,
                treemap_width: calc_treemap_width(initial_w),
                input_text: SmolStr::new_static("BTC-USDT-PERP"),
                status_title: SmolStr::new_static("Interactive Gallery Ready"),
                status_detail: SmolStr::new_static(
                    "Click controls, scroll the 50k DataGrid, hover Treemap tiles, or open Dialog.",
                ),
                status_tone: AlertTone::Info,
                click_count: 0,
                grid_model: DataGridModel::uniform(50_000, theme.density.row_height, px(220.0)),
                open_dialog_req: false,
                pending_dialog_action: None,
                active_dialog: None,
                canvas_root: None,
                left_vp: None,
                right_vp: None,
                echo_node: None,
                stats_node: None,
                status_slot: None,
                treemap_slot: None,
                treemap_hover_node: None,
                grid_slot: None,
                grid_range_node: None,
                dirty: true,
                status_dirty: false,
                treemap_dirty: false,
                grid_dirty: false,
            }
        }

        fn theme(&self) -> Arc<Theme> {
            Theme::from_config(ThemeConfig {
                market_scheme: self.market,
                density: self.density,
                reduce_motion: self.reduce_motion,
            })
        }

        fn set_status(&mut self, tone: AlertTone, title: SmolStr, detail: SmolStr, rebuild: bool) {
            self.status_tone = tone;
            self.status_title = title;
            self.status_detail = detail;
            if rebuild {
                self.dirty = true;
            } else {
                self.status_dirty = true;
            }
        }
    }

    fn calc_treemap_width(viewport_w: f32) -> f32 {
        (viewport_w - 520.0 - 68.0).clamp(240.0, 900.0).round()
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

    fn mount_status_into(
        ctx: &mut UiContext<'_>,
        slot: NodeId,
        title: SmolStr,
        detail: SmolStr,
        tone: AlertTone,
    ) {
        AlertBanner::new(title, tone)
            .detail(detail)
            .mount(ctx, slot);
    }

    fn remount_status(window: &mut Window, shared: &Rc<RefCell<GalleryState>>) {
        let (slot, theme, title, detail, tone) = {
            let mut st = shared.borrow_mut();
            st.status_dirty = false;
            (
                st.status_slot,
                st.theme(),
                st.status_title.clone(),
                st.status_detail.clone(),
                st.status_tone,
            )
        };
        if let Some(slot) = slot
            && window.tree.is_alive(slot)
        {
            clear_children(window, slot);
            let mut ctx = UiContext::new(window, theme);
            mount_status_into(&mut ctx, slot, title, detail, tone);
        }
    }

    fn mount_treemap_into(
        ctx: &mut UiContext<'_>,
        slot: NodeId,
        shared: &Rc<RefCell<GalleryState>>,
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
        let st_tm = Rc::clone(shared);
        TreemapView::new(&items, LogicalSize::new(px(width), px(120.0)))
            .hovered(hovered_tile)
            .mount(
                ctx,
                slot,
                Some(Rc::new(RefCell::new(move |idx| {
                    let mut s = st_tm.borrow_mut();
                    if s.hovered_tile != idx {
                        s.hovered_tile = idx;
                        s.treemap_dirty = true;
                    }
                }))),
            );
    }

    fn remount_treemap(window: &mut Window, shared: &Rc<RefCell<GalleryState>>) {
        let (slot, hover_node, theme, width, hovered_tile) = {
            let mut st = shared.borrow_mut();
            st.treemap_dirty = false;
            (
                st.treemap_slot,
                st.treemap_hover_node,
                st.theme(),
                st.treemap_width,
                st.hovered_tile,
            )
        };
        if let Some(hn) = hover_node
            && window.tree.is_alive(hn)
        {
            let lbl = hovered_tile
                .and_then(|i| TREEMAP_LABELS.get(i).copied())
                .unwrap_or("Hover any tile");
            if window.texts.set_plain(hn, lbl) {
                window
                    .tree
                    .mark_dirty(hn, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                window.mark_scene_dirty();
            }
        }
        if let Some(slot) = slot
            && window.tree.is_alive(slot)
        {
            clear_children(window, slot);
            let mut ctx = UiContext::new(window, theme);
            mount_treemap_into(&mut ctx, slot, shared, width, hovered_tile);
        }
    }

    fn mount_grid_into(
        ctx: &mut UiContext<'_>,
        slot: NodeId,
        shared: &Rc<RefCell<GalleryState>>,
    ) -> std::ops::Range<usize> {
        let cols = vec![
            GridColumn::new("sym", "Instrument", 1.3),
            GridColumn::new("last", "Last Price", 1.0).numeric(),
            GridColumn::new("chg", "24h Chg", 0.9).numeric(),
            GridColumn::new("vol", "Volume", 1.0).numeric(),
        ];
        let st_click = Rc::clone(shared);
        let st_scroll = Rc::clone(shared);
        let grid = DataGrid::new(cols)
            .on_row_click(Some(Rc::new(RefCell::new(move |row| {
                let mut s = st_click.borrow_mut();
                s.grid_model.selected_row = Some(row);
                s.grid_dirty = true;
                s.set_status(
                    AlertTone::Info,
                    format_smolstr!("Selected Row #{row}"),
                    SmolStr::new_static("50,000-row virtualized DataGrid row selection active."),
                    false,
                );
            }))))
            .on_scroll(Some(Rc::new(RefCell::new(move |dy| {
                let mut s = st_scroll.borrow_mut();
                let before = s.grid_model.scroll_y.0;
                s.grid_model.scroll_to(px(before + dy));
                if (s.grid_model.scroll_y.0 - before).abs() > 0.1 {
                    s.grid_dirty = true;
                }
            }))));
        let st_ref = shared.borrow();
        let (_, range, _) = grid.mount_virtual_with(
            ctx,
            slot,
            &st_ref.grid_model,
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

    fn remount_grid(window: &mut Window, shared: &Rc<RefCell<GalleryState>>) {
        let (slot, range_node, theme) = {
            let mut st = shared.borrow_mut();
            st.grid_dirty = false;
            (st.grid_slot, st.grid_range_node, st.theme())
        };
        if let Some(slot) = slot
            && window.tree.is_alive(slot)
        {
            clear_children(window, slot);
            let range = {
                let mut ctx = UiContext::new(window, theme);
                mount_grid_into(&mut ctx, slot, shared)
            };
            if let Some(rn) = range_node
                && window.tree.is_alive(rn)
                && window.texts.set_plain(
                    rn,
                    format_smolstr!("Rows {}..{} / 50,000", range.start, range.end),
                )
            {
                window
                    .tree
                    .mark_dirty(rn, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                window.mark_scene_dirty();
            }
        }
    }

    fn rebuild_ui(window: &mut Window, shared: &Rc<RefCell<GalleryState>>) {
        let (left_scroll, right_scroll) = {
            let st = shared.borrow();
            (
                st.left_vp
                    .map_or(LogicalPoint::ZERO, |n| window.scroll.offset(n)),
                st.right_vp
                    .map_or(LogicalPoint::ZERO, |n| window.scroll.offset(n)),
            )
        };
        let (
            theme,
            market,
            density,
            reduce_motion,
            segment,
            active_tab,
            margin_idx,
            post_only,
            reduce_only,
            progress,
            gauge_score,
            hovered_tile,
            treemap_width,
            input_text,
            status_title,
            status_detail,
            status_tone,
        ) = {
            let mut st = shared.borrow_mut();
            st.dirty = false;
            st.status_dirty = false;
            st.treemap_dirty = false;
            st.grid_dirty = false;
            st.active_dialog = None;
            st.treemap_width = calc_treemap_width(window.viewport.width.0);
            st.grid_model.list.item_height = st.theme().density.row_height;
            (
                st.theme(),
                st.market,
                st.density,
                st.reduce_motion,
                st.segment,
                st.active_tab,
                st.margin_idx,
                st.post_only,
                st.reduce_only,
                st.progress,
                st.gauge_score,
                st.hovered_tile,
                st.treemap_width,
                st.input_text.clone(),
                st.status_title.clone(),
                st.status_detail.clone(),
                st.status_tone,
            )
        };

        window.timeline.set_reduce_motion(reduce_motion);
        clear_children(window, window.tree.root());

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
        let st_mkt = Rc::clone(shared);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("intl", "Intl"),
                SegmentedOption::new("asia", "Asia"),
            ],
            usize::from(market == MarketColorScheme::Asia),
        )
        .mount_with(&mut ctx, header_controls, move |idx| {
            let mut s = st_mkt.borrow_mut();
            s.market = if idx == 0 {
                MarketColorScheme::International
            } else {
                MarketColorScheme::Asia
            };
            let name = if idx == 0 {
                "International (Green Up)"
            } else {
                "Asia (Red Up)"
            };
            s.set_status(
                AlertTone::Info,
                format_smolstr!("Market Scheme: {name}"),
                SmolStr::new_static("Market colors updated across all controls and charts."),
                true,
            );
        });

        let st_den = Rc::clone(shared);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("compact", "Compact"),
                SegmentedOption::new("balanced", "Balanced"),
                SegmentedOption::new("comfy", "Comfy"),
            ],
            density as usize,
        )
        .mount_with(&mut ctx, header_controls, move |idx| {
            let mut s = st_den.borrow_mut();
            let den = [Density::Compact, Density::Balanced, Density::Comfortable][idx.min(2)];
            s.density = den;
            s.set_status(
                AlertTone::Info,
                format_smolstr!("Density: {den:?}"),
                SmolStr::new_static("Row heights, control sizes, and font metrics updated."),
                true,
            );
        });

        let st_rm = Rc::clone(shared);
        Switch::new(reduce_motion)
            .label("Reduce Motion")
            .mount_with(&mut ctx, header_controls, move || {
                let mut s = st_rm.borrow_mut();
                s.reduce_motion = !s.reduce_motion;
                let en = s.reduce_motion;
                s.set_status(
                    AlertTone::Info,
                    format_smolstr!("Reduce Motion: {}", if en { "ON" } else { "OFF" }),
                    SmolStr::new_static("Animation timeline reduced-motion gate toggled."),
                    true,
                );
            });

        let st_dlg = Rc::clone(shared);
        Button::new("Open Dialog")
            .tone(ButtonTone::Primary)
            .leading_icon(IconName::Activity)
            .mount_with(&mut ctx, header_controls, move || {
                st_dlg.borrow_mut().open_dialog_req = true;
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
            let st = Rc::clone(shared);
            let mut b = Button::new(label).tone(tone);
            if let Some(ic) = icon {
                b = b.leading_icon(ic);
            }
            b.mount_with(&mut ctx, btn_row, move || {
                let mut s = st.borrow_mut();
                s.click_count += 1;
                let n = s.click_count;
                let alert = match tone {
                    ButtonTone::Buy | ButtonTone::Primary => AlertTone::Success,
                    ButtonTone::Sell | ButtonTone::Danger => AlertTone::Danger,
                    _ => AlertTone::Info,
                };
                s.set_status(
                    alert,
                    format_smolstr!("Clicked {label} (#{n})"),
                    SmolStr::new_static(
                        "Hover/press color & scale spring transitions verified live.",
                    ),
                    false,
                );
            });
        }
        Button::new("Disabled")
            .disabled(true)
            .mount(&mut ctx, btn_row);
        let st_ic = Rc::clone(shared);
        IconButton::new(IconName::Settings, "Settings")
            .tone(ButtonTone::Default)
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, btn_row, move || {
                st_ic.borrow_mut().set_status(
                    AlertTone::Info,
                    SmolStr::new_static("IconButton Activated"),
                    SmolStr::new_static("Monochrome white-matte icon tinting active."),
                    false,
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
        let st_cb = Rc::clone(shared);
        Checkbox::new("Post Only (3-state)", post_only).mount_with(
            &mut ctx,
            toggle_row,
            move || {
                let mut s = st_cb.borrow_mut();
                s.post_only = match s.post_only {
                    CheckState::Unchecked => CheckState::Indeterminate,
                    CheckState::Indeterminate => CheckState::Checked,
                    CheckState::Checked => CheckState::Unchecked,
                };
                let next = s.post_only;
                s.set_status(
                    AlertTone::Info,
                    format_smolstr!("Checkbox: {next:?}"),
                    SmolStr::new_static("Tri-state checkbox toggled."),
                    true,
                );
            },
        );
        Checkbox::new("Disabled", CheckState::Unchecked)
            .disabled(true)
            .mount_with(&mut ctx, toggle_row, || {});
        let st_sw = Rc::clone(shared);
        Switch::new(reduce_only)
            .label("Reduce Only")
            .mount_with(&mut ctx, toggle_row, move || {
                let mut s = st_sw.borrow_mut();
                s.reduce_only = !s.reduce_only;
                let on = s.reduce_only;
                s.set_status(
                    AlertTone::Info,
                    format_smolstr!("Reduce Only: {}", if on { "ON" } else { "OFF" }),
                    SmolStr::new_static("Switch track and thumb translated cleanly."),
                    true,
                );
            });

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
        let st_seg = Rc::clone(shared);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("spot", "Spot"),
                SegmentedOption::new("perp", "Perp"),
                SegmentedOption::new("opt", "Options"),
            ],
            segment,
        )
        .mount_with(&mut ctx, sel_row, move |idx| {
            let mut s = st_seg.borrow_mut();
            s.segment = idx;
            let lbl = ["Spot", "Perp", "Options"][idx.min(2)];
            s.set_status(
                AlertTone::Info,
                format_smolstr!("Instrument: {lbl}"),
                SmolStr::new_static("Segmented control selection changed."),
                true,
            );
        });

        let st_sel = Rc::clone(shared);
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
            let mut s = st_sel.borrow_mut();
            s.margin_idx = Some(idx);
            let lbl = ["Cross Margin", "Isolated Margin", "Portfolio Margin"][idx.min(2)];
            s.set_status(
                AlertTone::Success,
                format_smolstr!("Select: {lbl}"),
                SmolStr::new_static("Dropdown popup anchored & dismissed with in-place animation."),
                false,
            );
        });

        let st_tab = Rc::clone(shared);
        TabBar::new(
            vec![
                TabItem::new("ov", "Overview"),
                TabItem::new("fb", "Feedback"),
                TabItem::new("md", "Markdown"),
            ],
            active_tab,
        )
        .style(TabStyle::Underline)
        .mount_with(&mut ctx, left, move |idx| {
            let mut s = st_tab.borrow_mut();
            s.active_tab = idx;
            s.dirty = true;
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

        match active_tab {
            0 => {
                let badges = plain_box(
                    &mut ctx,
                    tab_card,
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
                    tab_card,
                    LayoutStyle::default()
                        .row()
                        .width_percent(1.0)
                        .align_center()
                        .gap(px(8.0), px(0.0)),
                );
                let st_dec = Rc::clone(shared);
                Button::new("-10%").size(ControlSize::Xs).mount_with(
                    &mut ctx,
                    prog_row,
                    move || {
                        let mut s = st_dec.borrow_mut();
                        s.progress = (s.progress - 0.1).clamp(0.0, 1.0);
                        s.gauge_score = (s.progress * 100.0).round() as u8;
                        s.dirty = true;
                    },
                );
                let bar_wrap = plain_box(
                    &mut ctx,
                    prog_row,
                    LayoutStyle::default().column().flex_grow(1.0),
                );
                ProgressBar::new(progress)
                    .height(px(6.0))
                    .tone(BadgeTone::Up)
                    .mount(&mut ctx, bar_wrap);
                let st_inc = Rc::clone(shared);
                Button::new("+10%").size(ControlSize::Xs).mount_with(
                    &mut ctx,
                    prog_row,
                    move || {
                        let mut s = st_inc.borrow_mut();
                        s.progress = (s.progress + 0.1).clamp(0.0, 1.0);
                        s.gauge_score = (s.progress * 100.0).round() as u8;
                        s.dirty = true;
                    },
                );
                RatioBar::new(progress).mount(&mut ctx, tab_card);
            }
            1 => {
                AlertBanner::new("Order Engine Connected", AlertTone::Success)
                    .detail("Zero-copy WGPU frame pacing active.")
                    .mount(&mut ctx, tab_card);
                AlertBanner::new("Margin Ratio Approaching Threshold", AlertTone::Warning)
                    .detail("Maintenance margin at 74.2%.")
                    .mount(&mut ctx, tab_card);
                AlertBanner::new("Simulated Reject Notice", AlertTone::Danger)
                    .detail("Post-only order would cross the book.")
                    .mount(&mut ctx, tab_card);
            }
            _ => {
                MarkdownView::new(
                    "### Market Snapshot\n- **BTC-USDT** `94,284.50` (+2.34%)\n  - Funding: *0.0100%* every 8h\n- 中文与 Emoji 混排验证 🚀",
                )
                .mount(&mut ctx, tab_card);
            }
        }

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
        let st_chg = Rc::clone(shared);
        let st_sub = Rc::clone(shared);
        TextInput::new(input_text)
            .placeholder("Type English or 中文 (Ctrl+C/V/Z)...")
            .leading_icon(IconName::Search)
            .width(px(300.0))
            .mount_with(
                &mut ctx,
                input_row,
                move |next| {
                    st_chg.borrow_mut().input_text = next;
                },
                move |val| {
                    st_sub.borrow_mut().set_status(
                        AlertTone::Success,
                        format_smolstr!("Submitted: {val}"),
                        SmolStr::new_static(
                            "Enter key submit callback fired without dropping focus.",
                        ),
                        false,
                    );
                },
            );
        TextInput::new("Invalid qty")
            .invalid(true)
            .width(px(140.0))
            .mount(&mut ctx, input_row);

        let status_slot = plain_box(
            &mut ctx,
            left,
            LayoutStyle::default().column().width_percent(1.0),
        );
        mount_status_into(
            &mut ctx,
            status_slot,
            status_title,
            status_detail,
            status_tone,
        );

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
        let label = match gauge_score {
            0..=24 => "Extreme Fear",
            25..=44 => "Fear",
            45..=55 => "Neutral",
            56..=74 => "Greed",
            _ => "Extreme Greed",
        };
        ArcGauge::new(gauge_score, label, px(188.0), px(118.0), bands).mount(&mut ctx, gauge_col);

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
        let hover_lbl = hovered_tile
            .and_then(|i| TREEMAP_LABELS.get(i).copied())
            .unwrap_or("Hover any tile");
        let treemap_hover_node = ctx.mount_text(
            tm_hdr,
            hover_lbl,
            TextRole::Meta,
            p.text_secondary,
            LayoutStyle::default(),
        );
        let treemap_slot = plain_box(
            &mut ctx,
            right,
            LayoutStyle::default().column().width_percent(1.0),
        );
        mount_treemap_into(&mut ctx, treemap_slot, shared, treemap_width, hovered_tile);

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
        let range = mount_grid_into(&mut ctx, grid_slot, shared);
        let grid_range_node = ctx.mount_text(
            grid_hdr,
            format_smolstr!("Rows {}..{} / 50,000", range.start, range.end),
            TextRole::Meta,
            p.text_secondary,
            LayoutStyle::default(),
        );

        let mut st = shared.borrow_mut();
        st.canvas_root = Some(root);
        st.left_vp = Some(left_vp);
        st.right_vp = Some(right_vp);
        st.echo_node = Some(echo_node);
        st.stats_node = Some(stats_node);
        st.status_slot = Some(status_slot);
        st.treemap_slot = Some(treemap_slot);
        st.treemap_hover_node = Some(treemap_hover_node);
        st.grid_slot = Some(grid_slot);
        st.grid_range_node = Some(grid_range_node);
    }

    fn dismiss_dialog(window: &mut Window, shared: &Rc<RefCell<GalleryState>>, confirmed: bool) {
        let (act, theme) = {
            let mut st = shared.borrow_mut();
            (st.active_dialog.take(), st.theme())
        };
        if let Some((sc, mo, id)) = act {
            Dialog::dismiss(window, sc, Some(mo), id, &theme);
            let mut s = shared.borrow_mut();
            if confirmed {
                s.set_status(
                    AlertTone::Success,
                    SmolStr::new_static("Dialog Confirmed"),
                    SmolStr::new_static(
                        "Modal dismissed with exit animation and focus trap released.",
                    ),
                    false,
                );
            } else {
                s.set_status(
                    AlertTone::Info,
                    SmolStr::new_static("Dialog Cancelled"),
                    SmolStr::new_static("Modal dismissed cleanly without confirming."),
                    false,
                );
            }
        }
    }

    fn open_dialog(window: &mut Window, shared: &Rc<RefCell<GalleryState>>) {
        let (root, theme) = {
            let st = shared.borrow();
            if st.active_dialog.is_some() {
                return;
            }
            let Some(r) = st.canvas_root else {
                return;
            };
            (r, st.theme())
        };
        let mut ctx = UiContext::new(window, Arc::clone(&theme));
        let st_cf = Rc::clone(shared);
        let st_cn = Rc::clone(shared);
        let st_dis = Rc::clone(shared);
        let (scrim, body, pid) = Dialog::new("Confirm Live Order")
            .description(
                "Verify glass overlay backdrop blur, focus trapping (Tab), Esc dismiss, and scrim click.",
            )
            .confirm_label("Confirm Order", ButtonTone::Buy)
            .mount_with(
                &mut ctx,
                root,
                move || st_cf.borrow_mut().pending_dialog_action = Some(true),
                move || st_cn.borrow_mut().pending_dialog_action = Some(false),
                Some(Box::new(move |_, win| {
                    let (act, th) = {
                        let mut s = st_dis.borrow_mut();
                        (s.active_dialog.take(), s.theme())
                    };
                    if let Some((sc, mo, id)) = act {
                        Dialog::dismiss(win, sc, Some(mo), id, &th);
                        st_dis.borrow_mut().set_status(
                            AlertTone::Info,
                            SmolStr::new_static("Dialog Dismissed (Esc)"),
                            SmolStr::new_static("Escape key closed modal with exit animation."),
                            false,
                        );
                    }
                })),
            );
        let modal = ctx.window.tree.parent(body).unwrap_or(scrim);
        shared.borrow_mut().active_dialog = Some((scrim, modal, pid));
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

    let state = Rc::new(RefCell::new(GalleryState::new(os_window.size().width.0)));
    let mut pacer = FramePacer::new(os_window.refresh_rate_hz());
    let start = Instant::now();
    let mut last_tick = start;
    let mut last_cursor = Cursor::Default;
    let mut last_echo = SmolStr::new_static("");

    if let Some(w) = app.window_mut(win_id) {
        rebuild_ui(w, &state);
        last_echo = state.borrow().input_text.clone();
    }

    loop {
        let alive = os_window.pump_with_live_resize(&event_loop, |size, scale| {
            let pw = (size.width.value() * scale.value()).round().max(1.0) as u32;
            let ph = (size.height.value() * scale.value()).round().max(1.0) as u32;
            renderer.resize(pw, ph);
            if let Some(w) = app.window_mut(win_id) {
                w.resize(size, scale);
                let next_w = calc_treemap_width(size.width.0);
                if (next_w - state.borrow().treemap_width).abs() >= 4.0 {
                    state.borrow_mut().treemap_width = next_w;
                    remount_treemap(w, &state);
                }
            }
            let now_s = start.elapsed().as_secs_f64();
            let _ = app.step_window_with(win_id, now_s, 0.0, &mut renderer);
        });
        if !alive || os_window.close_requested() {
            break;
        }

        let inputs = os_window.drain_inputs();
        if let Some(w) = app.window_mut(win_id) {
            for input in &inputs {
                if let InputKind::WindowResized { size, scale } = input {
                    w.resize(*size, *scale);
                    let pw = (size.width.value() * scale.value()).round().max(1.0) as u32;
                    let ph = (size.height.value() * scale.value()).round().max(1.0) as u32;
                    renderer.resize(pw, ph);
                    let next_w = calc_treemap_width(size.width.0);
                    if (next_w - state.borrow().treemap_width).abs() >= 4.0 {
                        let mut st = state.borrow_mut();
                        st.treemap_width = next_w;
                        st.treemap_dirty = true;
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
        }

        let (
            need_rebuild,
            need_dialog,
            dialog_action,
            need_status,
            need_treemap,
            need_grid,
            cur_input,
            echo_node,
        ) = {
            let mut st = state.borrow_mut();
            let od = std::mem::take(&mut st.open_dialog_req);
            let da = st.pending_dialog_action.take();
            (
                st.dirty,
                od,
                da,
                st.status_dirty,
                st.treemap_dirty,
                st.grid_dirty,
                st.input_text.clone(),
                st.echo_node,
            )
        };
        if let Some(w) = app.window_mut(win_id) {
            if let Some(confirmed) = dialog_action {
                dismiss_dialog(w, &state, confirmed);
            }
            if need_rebuild {
                rebuild_ui(w, &state);
                last_echo = state.borrow().input_text.clone();
            } else {
                if need_status || state.borrow().status_dirty {
                    remount_status(w, &state);
                }
                if need_treemap {
                    remount_treemap(w, &state);
                }
                if need_grid {
                    remount_grid(w, &state);
                }
                if cur_input != last_echo {
                    last_echo = cur_input.clone();
                    if let Some(en) = echo_node
                        && w.tree.is_alive(en)
                        && w.texts
                            .set_plain(en, format_smolstr!("Editor value: {cur_input}"))
                    {
                        w.tree
                            .mark_dirty(en, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
                        w.mark_scene_dirty();
                    }
                }
            }
            if need_dialog {
                open_dialog(w, &state);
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
                && let (Some(sn), Some(w)) = (state.borrow().stats_node, app.window_mut(win_id))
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

        let needs_work = app.window(win_id).is_some_and(Window::needs_work);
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

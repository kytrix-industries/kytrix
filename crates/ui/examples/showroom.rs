use std::{cell::RefCell, env, path::PathBuf, rc::Rc, sync::Arc};

use smol_str::format_smolstr;
use ui::{
    app::Window,
    chart::{BarInstance, ChartContent, PolylineLayer},
    controls::{
        button::{
            Button, ButtonTone, IconButton, IconButtonStyle, SegmentedControl, SegmentedOption,
        },
        feedback::{
            AlertBanner, AlertTone, Badge, BadgeTone, BrandLoader, ProgressBar, RatioBar, Spinner,
            ToastHost, ToastItem, ToastTone,
        },
        forms::{FormField, Kbd, SectionCard, SettingRow},
        input::{NumberInput, SearchInput, SecretInput, TextInput},
        menu::{DropdownMenu, MenuEntry, MenuItem},
        navigation::ScrollArea,
        overlay::{ConfirmDialog, HoverCard, ModalPreset, ModalShell, Popover},
        pane::{FloatingCanvasToolbar, PaneFooter, PaneHeader, PaneToolbar},
        select::{Combobox, MultiCombobox, MultiSelect, Select, SelectOption},
        tabs::{TabBar, TabItem},
        toggle::{CheckState, Checkbox, RadioCard, RadioGroup, RadioOption, Switch},
        tooltip::Tooltip,
        virtual_list::{VirtualList, VirtualListModel},
    },
    event::InputKind,
    finance::{
        depth_bar::{DepthRow, DepthSide},
        metric::{FeedStatus, FeedStatusPill},
        mode_glyph::{MarketModeGlyph, MarketModeGlyphKind},
        numeric::NumericText,
    },
    headless::{HeadlessApp, HeadlessBackend},
    interaction::PopupSide,
    kit::{
        context::UiContext,
        icon::{Icon, IconName},
        surface::{CanvasRoot, GlassPanel},
    },
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    reactive::ReactiveRuntime,
    runtime::{
        desktop::DesktopApp,
        types::{ChromeRegions, HostCommand, RuntimeContext, WindowConfig, WindowDelegate},
    },
    style::{Cursor, LayoutStyle, VisualStyle},
    theme::{ControlSize, IconSize, MarketColorScheme, SurfaceRole, TextRole, Theme, ThemeConfig},
    tree::NodeId,
};

const ATLAS_WIDTH: f32 = 1880.0;
const ATLAS_HEIGHT: f32 = 1040.0;
const ATLAS_SCALES: [f32; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

fn main() {
    let args: Vec<String> = env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--export-dir") {
        let Some(dir) = args.get(pos + 1) else {
            eprintln!("missing path after --export-dir");
            std::process::exit(2);
        };
        if let Err(err) = export_atlases(PathBuf::from(dir)) {
            eprintln!("showroom export error: {err}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(err) = run_interactive() {
        eprintln!("showroom error: {err}");
        std::process::exit(1);
    }
}

fn export_atlases(out_dir: PathBuf) -> Result<(), ui::error::EngineError> {
    std::fs::create_dir_all(&out_dir).map_err(|e| {
        ui::error::EngineError::Render(ui::error::RenderError::Readback(e.to_string().into()))
    })?;
    for scale in ATLAS_SCALES {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let vp = LogicalSize::new(px(ATLAS_WIDTH), px(ATLAS_HEIGHT));
        let win_id = app.create_window("Kytrix UI Showroom", vp, ScaleFactor::new(scale))?;
        let theme = Theme::from_config(ThemeConfig {
            market_scheme: MarketColorScheme::International,
            reduce_motion: true,
        });
        let mut state = {
            let win = app.window_mut(win_id).expect("headless window");
            mount_showroom(win, &theme, true)
        };
        let _ = app.step_until_idle(win_id, 16.0, 4)?;
        if let Some(win) = app.window_mut(win_id) {
            if let Some(vp_node) = find_scroll_viewport(win) {
                win.set_scroll_offset(vp_node, ui::math::LogicalPoint::new(px(0.0), px(48.0)));
            }
            open_export_overlays(win, &theme, &mut state);
        }
        let _ = app.step_until_idle(win_id, 16.0, 4)?;
        let img = app.render_to_image(win_id, 16.0)?;
        let path = out_dir.join(
            format!("showroom_{scale:.2}x.png")
                .replace(".00x", ".0x")
                .replace(".50x", ".5x"),
        );
        img.save_png(&path)?;
    }
    Ok(())
}

fn run_interactive() -> Result<(), ui::error::EngineError> {
    struct ShowroomDelegate {
        theme: Arc<Theme>,
        toast: Option<ToastHost>,
        last_cursor: Cursor,
    }

    impl WindowDelegate for ShowroomDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _ctx: &RuntimeContext,
        ) {
            let state = mount_showroom(window, &self.theme, false);
            self.toast = Some(state.toast);
        }

        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            let out = window.handle_input(input);
            if matches!(
                input,
                InputKind::PointerMove { .. }
                    | InputKind::PointerEnter { .. }
                    | InputKind::PointerDown { .. }
                    | InputKind::PointerUp { .. }
            ) {
                self.last_cursor = out.cursor;
            }
            out.handled || out.hovered_changed || out.scroll_changed || out.focus_changed
        }

        fn tick(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            if let Some(toast) = &mut self.toast {
                let now_s = window.clock_s();
                toast.tick(window, now_s, &self.theme);
            }
            false
        }

        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }

        fn current_cursor(&self) -> Cursor {
            self.last_cursor
        }

        fn set_maximized(&mut self, _maximized: bool) {}

        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }

        fn shutdown(&mut self) {}
    }

    let config = WindowConfig {
        title: String::from("Kytrix UI Design System — Showroom"),
        size: LogicalSize::new(px(ATLAS_WIDTH), px(ATLAS_HEIGHT)),
        min_size: Some(LogicalSize::new(px(1280.0), px(820.0))),
        max_size: None,
        resizable: true,
        borderless_chrome: false,
        dark_mode: true,
    };
    let delegate = ShowroomDelegate {
        theme: Theme::from_config(ThemeConfig {
            market_scheme: MarketColorScheme::International,
            reduce_motion: false,
        }),
        toast: None,
        last_cursor: Cursor::Default,
    };
    DesktopApp::run(config, delegate)
}

struct ExportAnchors {
    modal_slot: NodeId,
    select: ui::controls::select::SelectHandle,
    combobox: ui::controls::select::ComboboxHandle,
    menu_anchor: NodeId,
    pop_anchor: NodeId,
    hc_anchor: NodeId,
    tip_anchor: NodeId,
}

struct ShowroomState {
    toast: ToastHost,
    export: ExportAnchors,
}

fn plain(ctx: &mut UiContext<'_>, parent: NodeId, layout: LayoutStyle) -> NodeId {
    ctx.mount_box(parent, layout, VisualStyle::default())
}

fn row_wrap(ctx: &mut UiContext<'_>, parent: NodeId, gap_x: f32, gap_y: f32) -> NodeId {
    plain(
        ctx,
        parent,
        LayoutStyle::default()
            .row()
            .wrap()
            .width_percent(1.0)
            .align_center()
            .gap(px(gap_x), px(gap_y)),
    )
}

fn mount_showroom(window: &mut Window, theme: &Arc<Theme>, _export_mode: bool) -> ShowroomState {
    window.set_reduce_motion(theme.config.reduce_motion);
    let (toast_host, export, scroll_vp) = {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let (p, sp, ch) = (ctx.theme.palette, ctx.theme.spacing, ctx.theme.chrome);
        let backdrop = ctx.theme.circadian_backdrop(14.5 * 60.0);
        ctx.window.set_canvas_backdrop(Some(backdrop));

        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().column());

        let titlebar = plain(
            &mut ctx,
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ch.titlebar)
                .padding(LogicalEdges::xy(sp.md, px(0.0)))
                .align_center()
                .justify_between()
                .flex_shrink(0.0),
        );
        let tb_left = plain(
            &mut ctx,
            titlebar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.sm, px(0.0)),
        );
        Icon::new(IconName::SquareLogo)
            .icon_size(IconSize::Sm)
            .color(p.accent)
            .mount(&mut ctx, tb_left);
        ctx.mount_text(
            tb_left,
            "KYTRIX TERMINAL — UI DESIGN SYSTEM SHOWROOM",
            TextRole::PanelTitle,
            p.text_primary,
            LayoutStyle::default(),
        );
        Badge::new("GLASS-NATIVE v2.0")
            .tone(BadgeTone::Accent)
            .mount(&mut ctx, tb_left);

        let tb_right = plain(
            &mut ctx,
            titlebar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.xs, px(0.0)),
        );
        Button::new("Workspaces")
            .size(ControlSize::Md)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::Layers)
            .mount(&mut ctx, tb_right);
        Button::new("Venues")
            .size(ControlSize::Md)
            .tone(ButtonTone::Default)
            .leading_icon(IconName::Globe)
            .mount(&mut ctx, tb_right);
        IconButton::new(IconName::Settings, "Settings")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .mount(&mut ctx, tb_right);
        IconButton::new(IconName::Minimize, "Minimize")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .mount(&mut ctx, tb_right);
        IconButton::new(IconName::Maximize, "Maximize")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .mount(&mut ctx, tb_right);
        IconButton::new(IconName::Close, "Close")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .tone(ButtonTone::Danger)
            .mount(&mut ctx, tb_right);

        let workspace = plain(
            &mut ctx,
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .padding(LogicalEdges::all(sp.md))
                .gap(sp.md, px(0.0)),
        );

        let toast_host = ToastHost::mount(&mut ctx);
        let toast_shared = Rc::new(RefCell::new(toast_host.clone()));

        let col1 = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(452.0))
                    .height_percent(1.0)
                    .min_height(px(0.0)),
            )
            .mount(&mut ctx, workspace);
        let (_, c1_hdr_l, c1_hdr_r) = PaneHeader::new()
            .title("Controls, Inputs & Selection")
            .icon(IconName::Sliders)
            .mount(&mut ctx, col1);
        let _ = c1_hdr_l;
        Badge::new("Xs / Sm / Md")
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx, c1_hdr_r);
        IconButton::new(IconName::Refresh, "Refresh")
            .size(ControlSize::Xs)
            .style(IconButtonStyle::TintOnly)
            .mount(&mut ctx, c1_hdr_r);

        let (_, c1_tb) = PaneToolbar::new().mount(&mut ctx, col1);
        SearchInput::new("")
            .placeholder("Quick filter...")
            .size(ControlSize::Xs)
            .width(px(132.0))
            .mount(&mut ctx, c1_tb);
        Select::new(
            vec![
                SelectOption::new("15m", "15m"),
                SelectOption::new("1h", "1h"),
            ],
            Some(0),
        )
        .size(ControlSize::Xs)
        .fit_content(true)
        .mount(&mut ctx, c1_tb);
        let seg_tb = Rc::new(RefCell::new(
            SegmentedControl::new(
                vec![
                    SegmentedOption::new("all", "All"),
                    SegmentedOption::new("bids", "Bids"),
                    SegmentedOption::new("asks", "Asks"),
                ],
                0,
            )
            .size(ControlSize::Xs)
            .mount(&mut ctx, c1_tb),
        ));
        let _ = seg_tb;
        Button::new("Filter")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .active(true)
            .mount(&mut ctx, c1_tb);
        IconButton::new(IconName::Refresh, "Refresh toolbar")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount(&mut ctx, c1_tb);

        let c1_body = plain(
            &mut ctx,
            col1,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .padding(LogicalEdges::all(sp.md))
                .gap(px(0.0), sp.sm),
        );

        let sec_btn = SectionCard::new()
            .title("Buttons, IconButtons & SegmentedControl (Xs 24 / Md 32)")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.sm)
            .mount(&mut ctx, c1_body);
        let btn_r1 = row_wrap(&mut ctx, sec_btn, sp.xs.0, sp.xs.0);
        for (lbl, tone, ic) in [
            ("Primary", ButtonTone::Primary, Some(IconName::Activity)),
            ("Default", ButtonTone::Default, None),
            ("Ghost", ButtonTone::Ghost, None),
            ("Buy", ButtonTone::Buy, Some(IconName::ArrowUp)),
            ("Sell", ButtonTone::Sell, Some(IconName::ArrowDown)),
            ("Danger", ButtonTone::Danger, Some(IconName::AlertTriangle)),
        ] {
            let mut b = Button::new(lbl).tone(tone).size(ControlSize::Xs);
            if let Some(i) = ic {
                b = b.leading_icon(i);
            }
            b.mount(&mut ctx, btn_r1);
        }
        let btn_r2 = row_wrap(&mut ctx, sec_btn, sp.xs.0, sp.xs.0);
        Button::new("Disabled")
            .size(ControlSize::Xs)
            .disabled(true)
            .mount(&mut ctx, btn_r2);
        Button::new("Loading")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Primary)
            .loading(true)
            .mount(&mut ctx, btn_r2);
        IconButton::new(IconName::Settings, "Surface")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount(&mut ctx, btn_r2);
        IconButton::new(IconName::Pin, "Active")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .active(true)
            .mount(&mut ctx, btn_r2);
        IconButton::new(IconName::Trash, "Disabled icon")
            .size(ControlSize::Xs)
            .disabled(true)
            .mount(&mut ctx, btn_r2);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("1m", "1m"),
                SegmentedOption::new("5m", "5m"),
                SegmentedOption::new("1h", "1h"),
            ],
            1,
        )
        .size(ControlSize::Xs)
        .mount(&mut ctx, btn_r2);
        let btn_r3 = row_wrap(&mut ctx, sec_btn, sp.xs.0, sp.xs.0);
        Button::new("Md Primary")
            .size(ControlSize::Md)
            .tone(ButtonTone::Primary)
            .leading_icon(IconName::Activity)
            .mount(&mut ctx, btn_r3);
        Button::new("Md Default")
            .size(ControlSize::Md)
            .mount(&mut ctx, btn_r3);
        IconButton::new(IconName::Settings, "Md Icon")
            .size(ControlSize::Md)
            .tone(ButtonTone::Default)
            .mount(&mut ctx, btn_r3);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("mda", "Md A"),
                SegmentedOption::new("mdb", "Md B"),
            ],
            0,
        )
        .size(ControlSize::Md)
        .mount(&mut ctx, btn_r3);
        let btn_r4 = row_wrap(&mut ctx, sec_btn, sp.sm.0, sp.xs.0);
        ctx.mount_text(
            btn_r4,
            "16px Mode Glyphs",
            TextRole::CompactLabel,
            p.text_muted,
            LayoutStyle::default(),
        );
        mount_showroom_mode_seg(
            &mut ctx,
            btn_r4,
            &[
                (
                    "book_both",
                    "Order Book",
                    MarketModeGlyphKind::OrderBookBoth,
                ),
                ("book_bids", "Bids Only", MarketModeGlyphKind::UpOnly),
                ("book_asks", "Asks Only", MarketModeGlyphKind::DownOnly),
            ],
        );
        mount_showroom_mode_seg(
            &mut ctx,
            btn_r4,
            &[
                ("stream_uni", "Unified", MarketModeGlyphKind::StreamUnified),
                ("stream_split", "Split", MarketModeGlyphKind::StreamSplit),
                ("stream_up", "Buys Only", MarketModeGlyphKind::UpOnly),
                ("stream_down", "Sells Only", MarketModeGlyphKind::DownOnly),
            ],
        );

        let sec_inp = SectionCard::new()
            .title("Inputs, Focus Glow & Validation")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.sm)
            .mount(&mut ctx, c1_body);
        let inp_r1 = plain(
            &mut ctx,
            sec_inp,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, px(0.0)),
        );
        let inp_c1 = plain(
            &mut ctx,
            inp_r1,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0)),
        );
        FormField::new("Rest Input").mount_with(&mut ctx, inp_c1, |c, slot| {
            TextInput::new("BTC-USDT-PERP")
                .size(ControlSize::Sm)
                .mount(c, slot)
        });
        let inp_c2 = plain(
            &mut ctx,
            inp_r1,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0)),
        );
        FormField::new("Required Input")
            .required(true)
            .mount_with(&mut ctx, inp_c2, |c, slot| {
                TextInput::new("94,284.50")
                    .size(ControlSize::Sm)
                    .mount(c, slot)
            });

        let inp_r2 = plain(
            &mut ctx,
            sec_inp,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, px(0.0)),
        );
        let inp_c3 = plain(
            &mut ctx,
            inp_r2,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0)),
        );
        FormField::new("Invalid")
            .error("Must be > 0")
            .mount_with(&mut ctx, inp_c3, |c, slot| {
                TextInput::new("-12.0")
                    .size(ControlSize::Sm)
                    .invalid(true)
                    .mount(c, slot)
            });
        let inp_c4 = plain(
            &mut ctx,
            inp_r2,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0)),
        );
        FormField::new("Disabled")
            .helper("Locked while syncing")
            .mount_with(&mut ctx, inp_c4, |c, slot| {
                TextInput::new("Read-only value")
                    .size(ControlSize::Sm)
                    .disabled(true)
                    .mount(c, slot)
            });

        let inp_r3 = plain(
            &mut ctx,
            sec_inp,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, px(0.0)),
        );
        let s_wrap = plain(
            &mut ctx,
            inp_r3,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0)),
        );
        SearchInput::new("ETH-PERP")
            .size(ControlSize::Sm)
            .mount(&mut ctx, s_wrap);
        let sec_wrap = plain(
            &mut ctx,
            inp_r3,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .min_width(px(0.0)),
        );
        SecretInput::new("sk_live_kytrix_9941")
            .size(ControlSize::Sm)
            .mount(&mut ctx, sec_wrap);
        let num_wrap = plain(
            &mut ctx,
            sec_inp,
            LayoutStyle::default().column().width(px(210.0)),
        );
        NumberInput::new(94284.50)
            .size(ControlSize::Sm)
            .unit("USDT")
            .mount(&mut ctx, num_wrap);

        let sec_sel = SectionCard::new()
            .title("Toggles, Choice & Overlays (<12 Select / >=12 Combobox)")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.sm)
            .mount(&mut ctx, c1_body);
        let chk_r = row_wrap(&mut ctx, sec_sel, sp.md.0, sp.xs.0);
        let cb_post = Rc::new(RefCell::new(None));
        let cb_ref = Rc::clone(&cb_post);
        let cb_h =
            Checkbox::new("Checked", CheckState::Checked).mount_with(&mut ctx, chk_r, move || {});
        *cb_ref.borrow_mut() = Some(cb_h);
        Checkbox::new("Mixed", CheckState::Indeterminate).mount_with(&mut ctx, chk_r, || {});
        Checkbox::new("Unchecked", CheckState::Unchecked).mount_with(&mut ctx, chk_r, || {});
        Checkbox::new("Disabled", CheckState::Unchecked)
            .disabled(true)
            .mount_with(&mut ctx, chk_r, || {});

        let sw_r = row_wrap(&mut ctx, sec_sel, sp.md.0, sp.xs.0);
        Switch::new(true)
            .label("Active")
            .mount_with(&mut ctx, sw_r, || {});
        Switch::new(false)
            .label("Off")
            .mount_with(&mut ctx, sw_r, || {});
        Switch::new(false)
            .label("Disabled")
            .disabled(true)
            .mount_with(&mut ctx, sw_r, || {});
        Kbd::new("Ctrl+K").mount(&mut ctx, sw_r);
        Kbd::new("Esc").mount(&mut ctx, sw_r);

        let rad_r = row_wrap(&mut ctx, sec_sel, sp.md.0, sp.xs.0);
        RadioGroup::new(
            vec![
                RadioOption::new("cross", "Cross"),
                RadioOption::new("iso", "Isolated"),
                RadioOption::new("pm", "Portfolio"),
            ],
            Some(0),
        )
        .horizontal(true)
        .mount(&mut ctx, rad_r);
        RadioCard::new("Maker Rebate")
            .description("-0.01% fee")
            .selected(true)
            .mount(&mut ctx, rad_r);

        let dd_r = row_wrap(&mut ctx, sec_sel, sp.sm.0, sp.xs.0);
        Select::new(
            vec![
                SelectOption::new("intl", "International").meta("Green Up"),
                SelectOption::new("asia", "Asia").meta("Red Up"),
                SelectOption::new("custom", "Custom").meta("10x"),
            ],
            Some(0),
        )
        .width(px(196.0))
        .mount(&mut ctx, dd_r);
        let venue_opts: Vec<SelectOption> = (1..=14)
            .map(|i| {
                SelectOption::new(
                    format_smolstr!("v{i}"),
                    format_smolstr!("Venue #{i:02} Spot/Perp"),
                )
            })
            .collect();
        Combobox::new(venue_opts.clone(), Some(0))
            .width(px(196.0))
            .mount(&mut ctx, dd_r);

        let ms_r = row_wrap(&mut ctx, sec_sel, sp.sm.0, sp.xs.0);
        MultiSelect::new(
            vec![
                SelectOption::new("intl", "International").meta("Green Up"),
                SelectOption::new("asia", "Asia").meta("Red Up"),
                SelectOption::new("custom", "Custom").meta("10x"),
                SelectOption::new("eu", "Europe").meta("UTC+1"),
            ],
            vec![0, 1, 2],
        )
        .clearable(true)
        .width(px(196.0))
        .mount(&mut ctx, ms_r);
        MultiCombobox::new(venue_opts, vec![0, 1, 2, 3])
            .clearable(true)
            .width(px(196.0))
            .mount(&mut ctx, ms_r);

        let (_, c1_ft_l, c1_ft_r) = PaneFooter::new().mount(&mut ctx, col1);
        ctx.mount_text(
            c1_ft_l,
            "PaneFooter 28px · 4px Quantum Grid",
            TextRole::CompactLabel,
            p.text_muted,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            c1_ft_r,
            "12 items",
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default(),
        );

        let col2 = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(452.0))
                    .height_percent(1.0)
                    .min_height(px(0.0)),
            )
            .mount(&mut ctx, workspace);
        let (_, _, c2_hdr_r) = PaneHeader::new()
            .title("Typography, Feedback & Overlay Scrollbars")
            .icon(IconName::Activity)
            .mount(&mut ctx, col2);
        FeedStatusPill::new(FeedStatus::Connected {
            latency_ms: 6,
            hz: 144,
        })
        .mount(&mut ctx, c2_hdr_r);

        let c2_body = plain(
            &mut ctx,
            col2,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .padding(LogicalEdges::all(sp.md))
                .gap(px(0.0), sp.sm),
        );

        let sec_type = SectionCard::new()
            .title("Typography: UI Sans vs Mono (.tabular())")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.xs)
            .mount(&mut ctx, c2_body);
        let type_cols = plain(
            &mut ctx,
            sec_type,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.md, px(0.0)),
        );
        let type_l = plain(
            &mut ctx,
            type_cols,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .gap(px(0.0), sp.xxs),
        );
        for (lbl, role, col) in [
            (
                "ModalTitle 15/600 Sans",
                TextRole::ModalTitle,
                p.text_primary,
            ),
            (
                "SectionTitle 13/600 Sans",
                TextRole::SectionTitle,
                p.text_primary,
            ),
            (
                "PanelTitle 12/600 Sans",
                TextRole::PanelTitle,
                p.text_primary,
            ),
            (
                "ControlLabel 12/500 Sans",
                TextRole::ControlLabel,
                p.text_secondary,
            ),
            ("Body 12/400 Sans", TextRole::Body, p.text_secondary),
            (
                "CompactLabel 11/500 Sans",
                TextRole::CompactLabel,
                p.text_muted,
            ),
            ("Meta 11/400 Sans", TextRole::Meta, p.text_muted),
        ] {
            ctx.mount_text(type_l, lbl, role, col, LayoutStyle::default());
        }
        let type_r = plain(
            &mut ctx,
            type_cols,
            LayoutStyle::default()
                .column()
                .width(px(176.0))
                .gap(px(0.0), sp.xxs),
        );
        NumericText::raw("94,284.50")
            .role(TextRole::DisplayKpi)
            .unit("USDT")
            .mount(&mut ctx, type_r, LayoutStyle::default().width_percent(1.0));
        for (val, col) in [
            ("64,102.05", p.market_up),
            ("03,891.12", p.market_down),
            ("00,412.80", p.text_primary),
        ] {
            NumericText::raw(val)
                .role(TextRole::Numeric)
                .color(col)
                .mount(&mut ctx, type_r, LayoutStyle::default().width_percent(1.0));
        }
        let ts_nc = ctx
            .theme
            .text_style(TextRole::NumericCompact, p.text_muted)
            .with_align(ui::text::shaper::TextAlign::End);
        ctx.mount_text_styled(
            type_r,
            "14:22:08.412 UTC",
            ts_nc,
            LayoutStyle::default().width_percent(1.0),
        );
        let ts_code = ctx
            .theme
            .text_style(TextRole::Code, p.accent)
            .with_align(ui::text::shaper::TextAlign::End);
        ctx.mount_text_styled(
            type_r,
            "0x71C9...9A4F",
            ts_code,
            LayoutStyle::default().width_percent(1.0),
        );
        let stage_row = plain(
            &mut ctx,
            sec_type,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .align_center()
                .justify_between(),
        );
        ctx.mount_text(
            stage_row,
            "DisplayStage 32/600 Sans tnum",
            TextRole::Meta,
            p.text_muted,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            stage_row,
            "50%",
            TextRole::DisplayStage,
            p.accent,
            LayoutStyle::default(),
        );

        let sec_fb = SectionCard::new()
            .title("Decoupled Status Tones, Progress & Alerts")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.xs)
            .mount(&mut ctx, c2_body);
        let b_row = row_wrap(&mut ctx, sec_fb, sp.xs.0, sp.xs.0);
        for (lbl, tone, dot) in [
            ("SUCCESS", BadgeTone::Success, true),
            ("ACCENT", BadgeTone::Accent, false),
            ("UP", BadgeTone::Up, false),
            ("DOWN", BadgeTone::Down, false),
            ("WARN", BadgeTone::Warning, false),
            ("DANGER", BadgeTone::Danger, false),
            ("INFO", BadgeTone::Info, false),
            ("NEUTRAL", BadgeTone::Neutral, false),
        ] {
            Badge::new(lbl)
                .tone(tone)
                .live_dot(dot)
                .mount(&mut ctx, b_row);
        }
        Spinner::new(IconSize::Sm.px()).mount(&mut ctx, b_row);
        BrandLoader::new(px(24.0)).mount(&mut ctx, b_row);
        BrandLoader::new(px(32.0)).mount(&mut ctx, b_row);
        BrandLoader::new(px(36.0)).mount(&mut ctx, b_row);

        let bars_row = plain(
            &mut ctx,
            sec_fb,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .gap(px(0.0), sp.xs),
        );
        ProgressBar::new(0.78)
            .tone(BadgeTone::Success)
            .mount(&mut ctx, bars_row);
        ProgressBar::new(0.38)
            .tone(BadgeTone::Danger)
            .mount(&mut ctx, bars_row);
        RatioBar::new(0.64).mount(&mut ctx, bars_row);

        AlertBanner::new(
            "System Healthy (Constant Success Token)",
            AlertTone::Success,
        )
        .detail("Decoupled from MarketColorScheme.")
        .mount(&mut ctx, sec_fb);
        AlertBanner::new("Rate Limit Warning", AlertTone::Warning).mount(&mut ctx, sec_fb);
        AlertBanner::new("Validation Failed", AlertTone::Danger).mount(&mut ctx, sec_fb);

        let sec_sc = SectionCard::new()
            .title("Floating Overlay Scrollbars (ScrollArea & VirtualList)")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.xs)
            .mount(&mut ctx, c2_body);
        let sc_cols = plain(
            &mut ctx,
            sec_sc,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, px(0.0)),
        );
        let sa_box = plain(
            &mut ctx,
            sc_cols,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height(px(120.0)),
        );
        let sa_vp = ScrollArea::new().mount(&mut ctx, sa_box).viewport();
        for i in 1..=8 {
            let row = ctx.mount_surface(
                sa_vp,
                SurfaceRole::FlatRow,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(ch.compact_row_height)
                    .padding(LogicalEdges::xy(sp.sm, px(0.0)))
                    .align_center()
                    .justify_between()
                    .flex_shrink(0.0),
            );
            ctx.mount_text(
                row,
                format_smolstr!("Scroll item #{i:02}"),
                TextRole::Body,
                p.text_primary,
                LayoutStyle::default(),
            );
            ctx.mount_text(
                row,
                format_smolstr!("{}.0ms", i * 4),
                TextRole::NumericCompact,
                p.text_muted,
                LayoutStyle::default(),
            );
        }

        let vl_box = plain(
            &mut ctx,
            sc_cols,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height(px(120.0)),
        );
        let mut vl_model = VirtualListModel::uniform(200, ch.compact_row_height, px(120.0));
        vl_model.scroll_by(120.0);
        let vl = VirtualList::new("depth list").mount(&mut ctx, vl_box, None, None);
        vl.sync_rows(&mut ctx, &vl_model, |c, slot, idx| {
            let is_bid = idx % 2 == 0;
            DepthRow::new(
                format_smolstr!("{:.1}", 94280.0 - idx as f64 * 0.5),
                format_smolstr!("{:.2}", 1.2 + (idx % 7) as f64 * 0.4),
                format_smolstr!("{:.2}", 10.0 + idx as f64 * 1.1),
                ((idx % 9) as f32 + 1.0) / 10.0,
                if is_bid {
                    DepthSide::Bid
                } else {
                    DepthSide::Ask
                },
            )
            .mount(c, slot);
        });

        let (_, c2_ft_l, c2_ft_r) = PaneFooter::new().mount(&mut ctx, col2);
        ctx.mount_text(
            c2_ft_l,
            "VirtualList + ScrollArea synced",
            TextRole::CompactLabel,
            p.text_muted,
            LayoutStyle::default(),
        );
        ctx.mount_text(
            c2_ft_r,
            "200 rows",
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default(),
        );

        let col3_wrap = plain(
            &mut ctx,
            workspace,
            LayoutStyle::default()
                .column()
                .width(px(452.0))
                .height_percent(1.0)
                .min_height(px(0.0))
                .gap(px(0.0), sp.md),
        );
        let col3 = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(&mut ctx, col3_wrap);
        let (_, _, c3_hdr_r) = PaneHeader::new()
            .title("Surfaces, Panes & Overlays")
            .icon(IconName::Layers)
            .mount(&mut ctx, col3);
        Badge::new("GlassPanel")
            .tone(BadgeTone::Info)
            .mount(&mut ctx, c3_hdr_r);

        let c3_body = plain(
            &mut ctx,
            col3,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_height(px(0.0))
                .padding(LogicalEdges::all(sp.md))
                .gap(px(0.0), sp.sm),
        );

        TabBar::new(
            vec![
                TabItem::new("ov", "Underline"),
                TabItem::new("seg", "Tabs"),
                TabItem::new("cfg", "Panels"),
            ],
            0,
        )
        .mount(&mut ctx, c3_body);

        let sec_rows = SectionCard::new()
            .title("SettingRow (Fixed-Width Select & Switch)")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.sm)
            .mount(&mut ctx, c3_body);
        SettingRow::new("Market Color Scheme")
            .description("Controls financial up/down direction only")
            .control_width(px(164.0))
            .mount_with(&mut ctx, sec_rows, |c, slot| {
                Select::new(
                    vec![
                        SelectOption::new("intl", "International"),
                        SelectOption::new("asia", "Asia"),
                    ],
                    Some(0),
                )
                .size(ControlSize::Sm)
                .width(px(164.0))
                .mount(c, slot);
            });
        SettingRow::new("Reduced Motion")
            .description("Immediate toggle uses Switch")
            .mount_with(&mut ctx, sec_rows, |c, slot| {
                Switch::new(false).mount_with(c, slot, || {});
            });

        let sec_canvas = SectionCard::new()
            .title("Pure Canvas + FloatingCanvasToolbar (LocalLayer::Hud)")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.xs)
            .mount(&mut ctx, c3_body);
        let chart_box = ctx.mount_box(
            sec_canvas,
            LayoutStyle::default()
                .relative()
                .width_percent(1.0)
                .height(px(156.0))
                .overflow_hidden(),
            VisualStyle::default()
                .with_background(p.chart_canvas)
                .with_radius(ctx.theme.radius.base),
        );
        let mut chart = ChartContent::new();
        let mut candles = Vec::with_capacity(28);
        let mut pts = Vec::with_capacity(28);
        let mut price = 92.0f32;
        for i in 0..28 {
            let x = 22.0 + i as f32 * 14.5;
            let d = (i as f32 * 0.55).sin() * 14.0 + (i as f32 * 0.21).cos() * 7.0;
            let o = price;
            let c = (o + d * 0.35).clamp(32.0, 132.0);
            let h = o.min(c) - 9.0;
            let l = o.max(c) + 9.0;
            candles.push(BarInstance::candle(
                x,
                7.0,
                o,
                c,
                h,
                l,
                ctx.theme.market_color(c < o),
            ));
            pts.push(ui::math::LogicalPoint::new(px(x), px((o + c) * 0.5)));
            price = c;
        }
        chart.push_bars(candles);
        chart.push_polyline(PolylineLayer::new(pts, px(1.5), p.chart_series[0]));
        ctx.mount_chart(chart_box, chart, LayoutStyle::default().fill());

        let hud_bar = FloatingCanvasToolbar::new()
            .inset_x(sp.sm)
            .inset_y(sp.sm)
            .mount(&mut ctx, chart_box);
        SegmentedControl::new(
            vec![
                SegmentedOption::new("15m", "15m"),
                SegmentedOption::new("1h", "1h"),
                SegmentedOption::new("4h", "4h"),
            ],
            1,
        )
        .size(ControlSize::Xs)
        .mount(&mut ctx, hud_bar);
        IconButton::new(IconName::Compass, "Crosshair")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .mount(&mut ctx, hud_bar);
        IconButton::new(IconName::Sliders, "Indicators")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Default)
            .active(true)
            .mount(&mut ctx, hud_bar);

        let sec_ov = SectionCard::new()
            .title("Closed 7-Type Overlay Suite (OverlayPortal)")
            .padding(LogicalEdges::all(sp.md))
            .gap(sp.xs)
            .mount(&mut ctx, c3_body);
        let ov_r1 = row_wrap(&mut ctx, sec_ov, sp.xs.0, sp.xs.0);
        let confirm_btn = Button::new("ConfirmDialog")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Danger)
            .mount_with(&mut ctx, ov_r1, || {});
        let form_btn =
            Button::new("Form Modal")
                .size(ControlSize::Xs)
                .mount_with(&mut ctx, ov_r1, || {});
        let split_btn =
            Button::new("SplitPicker")
                .size(ControlSize::Xs)
                .mount_with(&mut ctx, ov_r1, || {});
        let toast_btn = Button::new("Push Toast")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Primary)
            .mount_with(&mut ctx, ov_r1, || {});

        let ov_r2 = row_wrap(&mut ctx, sec_ov, sp.xs.0, sp.xs.0);
        let dd_btn = Button::new("DropdownMenu")
            .size(ControlSize::Xs)
            .trailing_icon(IconName::ChevronDown)
            .mount_with(&mut ctx, ov_r2, || {});
        let menu_anchor = dd_btn.root();

        let pop_btn =
            Button::new("Popover")
                .size(ControlSize::Xs)
                .mount_with(&mut ctx, ov_r2, || {});
        let pop_anchor = pop_btn.root();

        let hc_btn = Button::new("HoverCard")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount(&mut ctx, ov_r2);
        HoverCard::new().attach(&mut ctx, hc_btn.root(), |c, root| {
            c.mount_text(
                root,
                "Non-blocking HoverCard (GlassFloating)",
                TextRole::ControlLabel,
                c.theme.palette.text_primary,
                LayoutStyle::default(),
            );
        });

        let tip_btn = Button::new("Tooltip Target")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount(&mut ctx, ov_r2);
        Tooltip::plain("Tooltip · GlassFloating 4px radius").attach(&mut ctx, tip_btn.root());

        let th_menu = Arc::clone(theme);
        ctx.window.on_event(
            menu_anchor,
            ui::interaction::EventPhase::Target,
            move |ev, win| {
                if let ui::interaction::RoutedEvent::Click { .. } = ev.event {
                    let mut inner = UiContext::new(win, Arc::clone(&th_menu));
                    open_sample_menu(&mut inner, menu_anchor);
                }
                ui::interaction::Propagation::Continue
            },
        );
        let th_pop = Arc::clone(theme);
        ctx.window.on_event(
            pop_anchor,
            ui::interaction::EventPhase::Target,
            move |ev, win| {
                if let ui::interaction::RoutedEvent::Click { .. } = ev.event {
                    let mut inner = UiContext::new(win, Arc::clone(&th_pop));
                    Popover::new().width(px(220.0)).open_anchored(
                        &mut inner,
                        pop_anchor,
                        |c, panel| {
                            c.mount_text(
                                panel,
                                "Anchored Popover",
                                TextRole::SectionTitle,
                                c.theme.palette.text_primary,
                                LayoutStyle::default(),
                            );
                            c.mount_text(
                                panel,
                                "Outside click closes & swallows event (blocked = true).",
                                TextRole::Meta,
                                c.theme.palette.text_secondary,
                                LayoutStyle::default(),
                            );
                        },
                        None,
                    );
                }
                ui::interaction::Propagation::Continue
            },
        );
        let th_cfm = Arc::clone(theme);
        ctx.window.on_event(
            confirm_btn.root(),
            ui::interaction::EventPhase::Target,
            move |ev, win| {
                if let ui::interaction::RoutedEvent::Click { .. } = ev.event {
                    let mut inner = UiContext::new(win, Arc::clone(&th_cfm));
                    ConfirmDialog::new("Confirm Reset")
                        .description(
                            "ModalPreset::Confirm (400px) with stacked FocusTrap and Esc dismiss.",
                        )
                        .confirm_label("Reset", ButtonTone::Danger)
                        .mount_with(&mut inner, || {}, || {}, None);
                }
                ui::interaction::Propagation::Continue
            },
        );
        let th_frm = Arc::clone(theme);
        ctx.window.on_event(
            form_btn.root(),
            ui::interaction::EventPhase::Target,
            move |ev, win| {
                if let ui::interaction::RoutedEvent::Click { .. } = ev.event {
                    let mut inner = UiContext::new(win, Arc::clone(&th_frm));
                    let h = ModalShell::new("API Credentials")
                        .preset(ModalPreset::Form)
                        .show_footer(true)
                        .mount(&mut inner, None);
                    FormField::new("Endpoint Label").required(true).mount_with(
                        &mut inner,
                        h.body(),
                        |c, s| {
                            TextInput::new("Production Primary").mount(c, s);
                        },
                    );
                    let pid = h.id();
                    if let Some(ft) = h.footer() {
                        let done = Button::new("Save").tone(ButtonTone::Primary).mount_with(
                            &mut inner,
                            ft,
                            || {},
                        );
                        inner.window.on_event(
                            done.root(),
                            ui::interaction::EventPhase::Target,
                            move |ev2, w2| {
                                if let ui::interaction::RoutedEvent::Click { .. } = ev2.event {
                                    w2.dismiss_overlay(pid);
                                }
                                ui::interaction::Propagation::Continue
                            },
                        );
                    }
                }
                ui::interaction::Propagation::Continue
            },
        );
        let th_sp = Arc::clone(theme);
        ctx.window.on_event(
            split_btn.root(),
            ui::interaction::EventPhase::Target,
            move |ev, win| {
                if let ui::interaction::RoutedEvent::Click { .. } = ev.event {
                    let mut inner = UiContext::new(win, Arc::clone(&th_sp));
                    let h = ModalShell::new("Instrument & Settings Picker")
                        .preset(ModalPreset::SplitPicker)
                        .mount(&mut inner, None);
                    inner.mount_text(
                        h.body(),
                        "ModalPreset::SplitPicker (840px, 760..=960px clamped).",
                        TextRole::Body,
                        inner.theme.palette.text_secondary,
                        LayoutStyle::default(),
                    );
                }
                ui::interaction::Propagation::Continue
            },
        );
        let th_ts = Arc::clone(theme);
        let ts_ref = Rc::clone(&toast_shared);
        ctx.window.on_event(
            toast_btn.root(),
            ui::interaction::EventPhase::Target,
            move |ev, win| {
                if let ui::interaction::RoutedEvent::Click { .. } = ev.event {
                    ts_ref.borrow_mut().push(
                        win,
                        ToastItem::new(ToastTone::Success, "Settings Saved")
                            .detail("Non-focus-stealing toast at top-center."),
                        &th_ts,
                    );
                }
                ui::interaction::Propagation::Continue
            },
        );

        let col4_wrap = plain(
            &mut ctx,
            workspace,
            LayoutStyle::default()
                .column()
                .flex_grow(1.0)
                .height_percent(1.0)
                .min_width(px(0.0))
                .min_height(px(0.0))
                .gap(px(0.0), sp.md),
        );
        let col4 = GlassPanel::new()
            .layout(LayoutStyle::default().column().width_percent(1.0))
            .mount(&mut ctx, col4_wrap);
        let (_, _, c4_hdr_r) = PaneHeader::new()
            .title("Overlay Suite Atlas (All 7 Types)")
            .icon(IconName::Layers)
            .mount(&mut ctx, col4);
        Badge::new("OverlayPortal")
            .tone(BadgeTone::Accent)
            .mount(&mut ctx, c4_hdr_r);
        let c4_body = plain(
            &mut ctx,
            col4,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .padding(LogicalEdges::all(sp.md))
                .gap(px(0.0), sp.sm),
        );
        let sec_c4_modal = SectionCard::new()
            .title("ModalShell · GlassModal + Scrim (400px)")
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(&mut ctx, c4_body);
        let c4_modal_slot = plain(
            &mut ctx,
            sec_c4_modal,
            LayoutStyle::default().width_percent(1.0).height(px(180.0)),
        );

        let sec_c4_sel = SectionCard::new()
            .title("Select (<12) & Combobox (>=12) Open Popups")
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(&mut ctx, c4_body);
        let c4_sel_row = plain(
            &mut ctx,
            sec_c4_sel,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, px(0.0)),
        );
        let c4_select = Select::new(
            vec![
                SelectOption::new("intl", "International").meta("Green Up"),
                SelectOption::new("asia", "Asia").meta("Red Up"),
                SelectOption::new("custom", "Custom").meta("10x"),
            ],
            Some(0),
        )
        .width(px(196.0))
        .animate_enter(false)
        .mount(&mut ctx, c4_sel_row);
        let c4_venue_opts: Vec<SelectOption> = (1..=14)
            .map(|i| {
                SelectOption::new(
                    format_smolstr!("v{i}"),
                    format_smolstr!("Venue #{i:02} Spot/Perp"),
                )
            })
            .collect();
        let c4_combobox = Combobox::new(c4_venue_opts, Some(0))
            .width(px(210.0))
            .popup_min_width(px(210.0))
            .max_popup_height(px(164.0))
            .animate_enter(false)
            .mount(&mut ctx, c4_sel_row);
        plain(
            &mut ctx,
            sec_c4_sel,
            LayoutStyle::default().width_percent(1.0).height(px(168.0)),
        );

        let sec_c4_pop = SectionCard::new()
            .title("DropdownMenu, Popover, HoverCard & Tooltip")
            .padding(LogicalEdges::all(sp.sm))
            .gap(sp.xs)
            .mount(&mut ctx, c4_body);
        let c4_pop_r1 = plain(
            &mut ctx,
            sec_c4_pop,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, px(0.0)),
        );
        let c4_menu_col = plain(
            &mut ctx,
            c4_pop_r1,
            LayoutStyle::default().row().width(px(196.0)),
        );
        let c4_menu_btn = Button::new("DropdownMenu")
            .size(ControlSize::Xs)
            .trailing_icon(IconName::ChevronDown)
            .mount(&mut ctx, c4_menu_col);
        let c4_pop_btn = Button::new("Popover")
            .size(ControlSize::Xs)
            .mount(&mut ctx, c4_pop_r1);
        plain(
            &mut ctx,
            sec_c4_pop,
            LayoutStyle::default().width_percent(1.0).height(px(124.0)),
        );
        let c4_pop_r2 = plain(
            &mut ctx,
            sec_c4_pop,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(sp.sm, px(0.0)),
        );
        let c4_hc_col = plain(
            &mut ctx,
            c4_pop_r2,
            LayoutStyle::default().row().width(px(196.0)),
        );
        let c4_hc_btn = Button::new("HoverCard")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount(&mut ctx, c4_hc_col);
        let c4_tip_btn = Button::new("Tooltip Target")
            .size(ControlSize::Xs)
            .tone(ButtonTone::Ghost)
            .mount(&mut ctx, c4_pop_r2);
        plain(
            &mut ctx,
            sec_c4_pop,
            LayoutStyle::default().width_percent(1.0).height(px(58.0)),
        );

        let export = ExportAnchors {
            modal_slot: c4_modal_slot,
            select: c4_select,
            combobox: c4_combobox,
            menu_anchor: c4_menu_btn.root(),
            pop_anchor: c4_pop_btn.root(),
            hc_anchor: c4_hc_btn.root(),
            tip_anchor: c4_tip_btn.root(),
        };

        let statusbar = plain(
            &mut ctx,
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(ch.status_bar)
                .padding(LogicalEdges::xy(sp.md, px(0.0)))
                .align_center()
                .justify_between()
                .flex_shrink(0.0),
        );
        let sb_l = plain(
            &mut ctx,
            statusbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.sm, px(0.0)),
        );
        FeedStatusPill::new(FeedStatus::Connected {
            latency_ms: 4,
            hz: 240,
        })
        .mount(&mut ctx, sb_l);
        ctx.mount_text(
            sb_l,
            "StatusBar 24px · Transparent · Dark-Only Constitution",
            TextRole::CompactLabel,
            p.text_muted,
            LayoutStyle::default(),
        );
        let sb_r = plain(
            &mut ctx,
            statusbar,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(sp.md, px(0.0)),
        );
        ctx.mount_text(
            sb_r,
            "14:22:08 UTC",
            TextRole::NumericCompact,
            p.text_secondary,
            LayoutStyle::default(),
        );

        (toast_host, export, sa_vp)
    };

    let _ = scroll_vp;

    ShowroomState {
        toast: toast_host,
        export,
    }
}

fn open_export_overlays(window: &mut Window, theme: &Arc<Theme>, state: &mut ShowroomState) {
    state.toast.push(
        window,
        ToastItem::new(ToastTone::Success, "Order Filled · BTC-PERP")
            .detail("0.50 BTC @ 94,284.50 USDT"),
        theme,
    );
    state.toast.push(
        window,
        ToastItem::new(ToastTone::Info, "ToastHost Stack (Max 3)")
            .detail("Anchored top-center below TitleBar 40px."),
        theme,
    );

    let modal_rect = window.node_screen_rect(state.export.modal_slot);
    {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        let mh = ModalShell::new("Confirm Reset")
            .subtitle("ModalPreset::Confirm · 400px")
            .preset(ModalPreset::Confirm)
            .show_footer(true)
            .animate_enter(false)
            .mount(&mut ctx, None);
        ctx.mount_text(
            mh.body(),
            "GlassModal surface with stacked FocusTrap and Esc dismiss.",
            TextRole::Body,
            ctx.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        if let Some(ft) = mh.footer() {
            Button::new("Cancel")
                .tone(ButtonTone::Default)
                .mount(&mut ctx, ft);
            Button::new("Reset")
                .tone(ButtonTone::Danger)
                .mount(&mut ctx, ft);
        }
        ctx.set_layout_style(
            mh.scrim(),
            LayoutStyle::default()
                .absolute()
                .inset_xy(modal_rect.origin.x, modal_rect.origin.y)
                .size(modal_rect.size.width, modal_rect.size.height)
                .align_center()
                .justify_center()
                .overflow_hidden(),
        );
        ctx.set_visual_style(
            mh.scrim(),
            VisualStyle::default()
                .with_background(ctx.theme.palette.scrim)
                .with_radius(ctx.theme.radius.base),
        );
    }

    state.export.select.open(window, false);
    state.export.combobox.open(window, false);

    let tip_rect = window.node_screen_rect(state.export.tip_anchor);
    {
        let mut ctx = UiContext::new(window, Arc::clone(theme));
        Popover::new()
            .width(px(210.0))
            .animate_enter(false)
            .open_anchored(
                &mut ctx,
                state.export.pop_anchor,
                |c, panel| {
                    c.mount_text(
                        panel,
                        "Anchored Popover",
                        TextRole::SectionTitle,
                        c.theme.palette.text_primary,
                        LayoutStyle::default(),
                    );
                    c.mount_text(
                        panel,
                        "Outside click closes & swallows event.",
                        TextRole::Meta,
                        c.theme.palette.text_secondary,
                        LayoutStyle::default(),
                    );
                },
                None,
            );
        HoverCard::new()
            .width(px(196.0))
            .animate_enter(false)
            .open_anchored(&mut ctx, state.export.hc_anchor, |c, root| {
                c.mount_text(
                    root,
                    "Non-blocking HoverCard",
                    TextRole::ControlLabel,
                    c.theme.palette.text_primary,
                    LayoutStyle::default(),
                );
                c.mount_text(
                    root,
                    "GlassFloating · zero layout",
                    TextRole::Meta,
                    c.theme.palette.text_secondary,
                    LayoutStyle::default(),
                );
            });
        let tip_style = ctx.theme.tooltip_style();
        let tip_vis = VisualStyle::default()
            .with_backdrop_blur(tip_style.backdrop_blur)
            .with_background(tip_style.background)
            .with_radius(tip_style.corner_radius)
            .with_shadow(tip_style.shadow);
        let tip_node = ctx.mount_in_portal(
            ui::interaction::OverlayLayer::Tooltip,
            LayoutStyle::default()
                .absolute()
                .inset_xy(
                    tip_rect.origin.x,
                    px(tip_rect.origin.y.0 + tip_rect.size.height.0 + 6.0),
                )
                .row()
                .align_center()
                .padding(LogicalEdges::new(px(8.0), px(4.0), px(8.0), px(4.0))),
            tip_vis,
        );
        ctx.mount_text(
            tip_node,
            "Tooltip · GlassFloating 4px radius",
            TextRole::Meta,
            tip_style.text_color,
            LayoutStyle::default(),
        );
        open_sample_menu(&mut ctx, state.export.menu_anchor);
    }
}

fn mount_showroom_mode_seg(
    ctx: &mut UiContext<'_>,
    parent: NodeId,
    items: &[(&str, &str, MarketModeGlyphKind)],
) {
    let options: Vec<SegmentedOption> = items
        .iter()
        .map(|&(id, lbl, _)| SegmentedOption::new(id, lbl).tooltip(lbl))
        .collect();
    let _ = SegmentedControl::new(options, 0)
        .size(ControlSize::Xs)
        .mount_custom(ctx, parent, |c, btn, idx, active| {
            MarketModeGlyph::new(items[idx].2)
                .active(active)
                .mount(c, btn)
        });
}

fn find_scroll_viewport(window: &Window) -> Option<NodeId> {
    let nodes = ui::headless::dump_dom_nodes(window);
    nodes
        .into_iter()
        .find(|n| n.a11y_role == Some(accesskit::Role::ScrollView))
        .map(|n| n.id)
}

fn open_sample_menu(ctx: &mut UiContext<'_>, anchor: NodeId) {
    DropdownMenu::new(vec![
        MenuEntry::Item(
            MenuItem::new("edit", "Edit Layout")
                .icon(IconName::PencilSimpleLine)
                .shortcut("Ctrl+E"),
        ),
        MenuEntry::Item(
            MenuItem::new("pin", "Pin Pane")
                .icon(IconName::Pin)
                .checked(true),
        ),
        MenuEntry::Divider,
        MenuEntry::Item(
            MenuItem::new("close", "Close Pane")
                .icon(IconName::Trash)
                .danger(true)
                .shortcut("Ctrl+W"),
        ),
    ])
    .side(PopupSide::Bottom)
    .min_width(px(148.0))
    .open(ctx, anchor, |_| {});
}

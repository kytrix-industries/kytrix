use ui_core::{
    event::{InputKind, KeyCode, KeyState, Modifiers},
    headless::{HeadlessApp, HeadlessBackend, save_snapshot_png},
    math::{LogicalEdges, LogicalPoint, LogicalRect, LogicalSize, ScaleFactor, px},
    style::{LayoutStyle, VisualStyle},
};
use ui_kit::prelude::*;

fn render_specimen(appearance: Appearance, out_path: &str) {
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = headless
        .create_window(
            "Kytrix Component Specimen",
            LogicalSize::new(px(1200.0), px(740.0)),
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
                .padding(LogicalEdges::all(px(12.0)))
                .gap(px(0.0), px(10.0)),
        );

        let amb_a = ctx.theme.palette.ambient_primary;
        let amb_b = ctx.theme.palette.ambient_secondary;
        ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(50.0), px(30.0))
                .size(px(320.0), px(180.0)),
            VisualStyle::default().with_shadow(ui_core::style::ShadowStyle {
                offset: LogicalPoint::ZERO,
                blur: px(160.0),
                spread: px(36.0),
                color: amb_a,
            }),
        );
        ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(760.0), px(460.0))
                .size(px(320.0), px(180.0)),
            VisualStyle::default().with_shadow(ui_core::style::ShadowStyle {
                offset: LogicalPoint::ZERO,
                blur: px(160.0),
                spread: px(36.0),
                color: amb_b,
            }),
        );

        let title_bar = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(38.0))
                    .padding(LogicalEdges::xy(px(12.0), px(0.0)))
                    .align_center()
                    .justify_between(),
            )
            .mount(&mut ctx, canvas);
        ctx.mount_text(
            title_bar,
            "Kytrix UI Kit · Obsidian Quartz Component Specimen (120° Optical Rim · r=4px/3px)",
            TextRole::Heading,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        Badge::new(match appearance {
            Appearance::Dark => "DARK · STANDARD",
            Appearance::Light => "LIGHT · CERAMIC",
        })
        .tone(BadgeTone::Accent)
        .mount(&mut ctx, title_bar);

        let row1 = ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );

        let btn_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().flex_grow(1.3))
            .mount(&mut ctx, row1);
        PanelHeader::new("Buttons & Segmented")
            .subtitle("Semantic Tones × Sizes")
            .mount(&mut ctx, btn_panel);
        let btn_body = ctx.mount_box(
            btn_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        let r_tones = ctx.mount_box(
            btn_body,
            LayoutStyle::default()
                .row()
                .wrap()
                .align_center()
                .gap(px(6.0), px(6.0)),
            VisualStyle::default(),
        );
        Button::new("Primary")
            .tone(ButtonTone::Primary)
            .mount(&mut ctx, r_tones);
        Button::new("Glass")
            .tone(ButtonTone::Glass)
            .leading_icon(IconName::Sliders)
            .mount(&mut ctx, r_tones);
        Button::new("Secondary")
            .tone(ButtonTone::Secondary)
            .mount(&mut ctx, r_tones);
        Button::new("Ghost")
            .tone(ButtonTone::Ghost)
            .mount(&mut ctx, r_tones);
        Button::new("Buy")
            .tone(ButtonTone::Buy)
            .mount(&mut ctx, r_tones);
        Button::new("Sell")
            .tone(ButtonTone::Sell)
            .mount(&mut ctx, r_tones);
        Button::new("Danger")
            .tone(ButtonTone::Danger)
            .mount(&mut ctx, r_tones);
        Button::new("Focused")
            .tone(ButtonTone::Glass)
            .focused_ring(true)
            .mount(&mut ctx, r_tones);
        Button::new("Disabled")
            .tone(ButtonTone::Glass)
            .disabled(true)
            .mount(&mut ctx, r_tones);

        let r_sizes = ctx.mount_box(
            btn_body,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        Button::new("XS 22px")
            .size(ControlSize::Xs)
            .mount(&mut ctx, r_sizes);
        Button::new("SM 26px")
            .size(ControlSize::Sm)
            .mount(&mut ctx, r_sizes);
        Button::new("MD 30px")
            .size(ControlSize::Md)
            .mount(&mut ctx, r_sizes);
        IconButton::new(IconName::Settings, "Settings")
            .tone(ButtonTone::Glass)
            .mount_with(&mut ctx, r_sizes, || {});
        IconButton::new(IconName::Refresh, "Refresh")
            .tone(ButtonTone::Ghost)
            .mount_with(&mut ctx, r_sizes, || {});
        SegmentedControl::new(
            vec![
                SegmentedOption::new("c", "Candles"),
                SegmentedOption::new("d", "Depth"),
                SegmentedOption::new("h", "Heatmap"),
            ],
            0,
        )
        .mount(&mut ctx, r_sizes);

        let form_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().flex_grow(1.0))
            .mount(&mut ctx, row1);
        PanelHeader::new("Inputs, Toggles & Select")
            .subtitle("IME + Spring Controls")
            .mount(&mut ctx, form_panel);
        let form_body = ctx.mount_box(
            form_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        let in_row = ctx.mount_box(
            form_body,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(6.0), px(0.0)),
            VisualStyle::default(),
        );
        TextInput::new("")
            .placeholder("Filter BTC / ETH / NVDA...")
            .leading_icon(IconName::Search)
            .width(px(210.0))
            .mount(&mut ctx, in_row);
        Select::new(
            vec![
                SelectOption::new("usdt", "USDT"),
                SelectOption::new("usd", "USD"),
            ],
            Some(0),
        )
        .width(px(90.0))
        .open(false, LogicalRect::ZERO)
        .mount(&mut ctx, in_row);

        let chk_row = ctx.mount_box(
            form_body,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        Checkbox::new("Whale Only", CheckState::Checked).mount_with(&mut ctx, chk_row, || {});
        Checkbox::new("Partial", CheckState::Indeterminate).mount_with(&mut ctx, chk_row, || {});
        Switch::new(true)
            .label("Auto-Follow")
            .mount_with(&mut ctx, chk_row, || {});

        let sl_row = ctx.mount_box(
            form_body,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(12.0), px(0.0)),
            VisualStyle::default(),
        );
        Slider::new(0.68).width(px(160.0)).mount(&mut ctx, sl_row);
        RadioGroup::new(
            vec![
                RadioOption::new("cross", "Cross"),
                RadioOption::new("iso", "Isolated"),
            ],
            0,
        )
        .mount(&mut ctx, sl_row);

        let row2 = ctx.mount_box(
            canvas,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .flex_grow(1.0)
                .gap(px(10.0), px(0.0)),
            VisualStyle::default(),
        );

        let nav_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().flex_grow(1.0))
            .mount(&mut ctx, row2);
        PanelHeader::new("Tabs, Tree & Feedback")
            .subtitle("Status · Progress · Swatches")
            .mount(&mut ctx, nav_panel);
        let nav_body = ctx.mount_box(
            nav_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        TabBar::new(
            vec![
                TabItem::new("pos", "Positions").badge("4"),
                TabItem::new("ord", "Open Orders").badge("12"),
                TabItem::new("hist", "History"),
            ],
            0,
        )
        .mount(&mut ctx, nav_body);
        Separator::horizontal().mount(&mut ctx, nav_body);

        let badge_row = ctx.mount_box(
            nav_body,
            LayoutStyle::default()
                .row()
                .wrap()
                .align_center()
                .gap(px(6.0), px(6.0)),
            VisualStyle::default(),
        );
        FeedStatusPill::new(FeedStatus::Connected {
            latency_ms: 8,
            hz: 144,
        })
        .mount(&mut ctx, badge_row);
        FeedStatusPill::new(FeedStatus::Reconnecting { attempt: 2, max: 5 })
            .mount(&mut ctx, badge_row);
        Badge::new("+4.12%")
            .tone(BadgeTone::Up)
            .mount(&mut ctx, badge_row);
        Badge::new("-1.85%")
            .tone(BadgeTone::Down)
            .mount(&mut ctx, badge_row);
        Spinner::new(px(16.0))
            .animated(false)
            .mount(&mut ctx, badge_row);

        AlertBanner::new("Low Margin Warning", AlertTone::Warning)
            .detail("BTC-PERP maintenance margin ratio at 78.4%")
            .mount(&mut ctx, nav_body);
        ProgressBar::new(0.72)
            .tone(BadgeTone::Up)
            .mount(&mut ctx, nav_body);
        RatioBar::new(0.64).mount(&mut ctx, nav_body);

        TreeView::new(vec![TreeItem::branch(
            "crypto",
            "Perpetual Futures",
            true,
            vec![
                TreeItem::leaf("btc", "BTC-PERP")
                    .with_meta("$94,284")
                    .with_selected(true),
                TreeItem::leaf("eth", "ETH-PERP").with_meta("$3,418"),
            ],
        )])
        .mount(&mut ctx, nav_body);

        let picker = ColorPicker::from_series(&ctx, 0);
        picker.mount(&mut ctx, nav_body);

        let fin_panel = GlassPanel::new()
            .layout(LayoutStyle::default().column().flex_grow(1.1))
            .mount(&mut ctx, row2);
        PanelHeader::new("Financial Data Primitives & Icons")
            .subtitle("Zero-Blur Data · Dimmed Zeros")
            .mount(&mut ctx, fin_panel);
        let fin_body = ctx.mount_box(
            fin_panel,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );

        let tiles = ctx.mount_box(
            fin_body,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        MetricTile::new("Portfolio NAV", "$1,482,910")
            .delta_pct(3.84)
            .subtitle("24h PnL: +$54,820")
            .mount(&mut ctx, tiles);
        MetricTile::new("BTC Position", "0.00482000")
            .unit("BTC")
            .ratio(0.68)
            .subtitle("Entry $91,840.0")
            .mount(&mut ctx, tiles);

        let num_row = ctx.mount_surface(
            fin_body,
            SurfaceRole::Sunken,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .padding(LogicalEdges::xy(px(10.0), px(6.0)))
                .align_center()
                .justify_between(),
        );
        ctx.mount_text(
            num_row,
            "NumericText (Dimmed Zeros)",
            TextRole::Meta,
            ctx.theme.palette.text_secondary,
            LayoutStyle::default(),
        );
        NumericText::from_price(0.00482, 8)
            .role(TextRole::Heading)
            .dim_trailing_zeros(true)
            .unit("BTC")
            .mount(&mut ctx, num_row, LayoutStyle::default());

        DepthRow::new("94,285.5", "8.2200", "11.09", 0.78, DepthSide::Ask)
            .mount(&mut ctx, fin_body);
        DepthRow::new("94,284.0", "9.6800", "14.82", 0.62, DepthSide::Bid)
            .mount(&mut ctx, fin_body);

        let icon_strip = ctx.mount_surface(
            fin_body,
            SurfaceRole::Sunken,
            LayoutStyle::default()
                .row()
                .wrap()
                .width_percent(1.0)
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(10.0), px(8.0))
                .align_center(),
        );
        let icons = [
            IconName::Search,
            IconName::Filter,
            IconName::Sliders,
            IconName::Bell,
            IconName::Settings,
            IconName::Pin,
            IconName::Lock,
            IconName::Eye,
            IconName::Copy,
            IconName::Refresh,
            IconName::Terminal,
            IconName::Maximize,
            IconName::ExternalLink,
            IconName::Sun,
            IconName::Moon,
            IconName::AlertTriangle,
            IconName::CheckCircle,
        ];
        for ic in icons {
            Icon::new(ic)
                .size(px(14.0))
                .color(ctx.theme.palette.text_primary)
                .mount(&mut ctx, icon_strip);
        }

        let root = ctx.root();
        ContextMenu::new(
            vec![
                MenuItem::Header("Elevated Overlay (blur=20px)".into()),
                MenuItem::action("pin", "Pin to Workspace")
                    .with_icon(IconName::Pin)
                    .with_shortcut("P"),
                MenuItem::action("alert", "Create Price Alert")
                    .with_icon(IconName::Bell)
                    .with_shortcut("Alt+A"),
                MenuItem::Separator,
                MenuItem::action("close", "Close Position")
                    .with_icon(IconName::XCircle)
                    .with_tone(MenuTone::Danger),
            ],
            LogicalPoint::new(px(910.0), px(500.0)),
        )
        .highlighted(Some(1))
        .mount(&mut ctx, root, None);
    }

    let outcome = headless.step_window(win, 200.0).expect("step");
    let img = headless.readback(win).expect("readback");
    save_snapshot_png(&img, out_path).expect("save png");
    println!(
        "Rendered {out_path} via {} in {} us | draw_calls={} effects={} glyphs={}",
        outcome.render_stats.backend_name,
        outcome.render_stats.frame_time_us,
        outcome.render_stats.draw_calls,
        outcome.render_stats.effect_quads,
        outcome.render_stats.glyph_quads,
    );
}

fn render_interactive_states(appearance: Appearance, out_path: &str) {
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = headless
        .create_window(
            "Kytrix Interactive Motion States",
            LogicalSize::new(px(1100.0), px(540.0)),
            ScaleFactor::ONE,
        )
        .expect("create window");

    let theme = Theme::from_config(ThemeConfig {
        appearance,
        ..Default::default()
    });

    let (hover_btn, text_node) = {
        let window = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(window, theme.clone());
        let canvas = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(18.0)))
                .gap(px(0.0), px(14.0)),
        );
        ctx.mount_text(
            canvas,
            match appearance {
                Appearance::Dark => {
                    "Interactive Motion & Focus States · Dark Obsidian Quartz (Live Hover / Press / Focus Ring / Caret & Selection / Glass Dialog Enter)"
                }
                Appearance::Light => {
                    "Interactive Motion & Focus States · Light Mineral Ceramic (Live Hover / Press / Focus Ring / Caret & Selection / Glass Dialog Enter)"
                }
            },
            TextRole::Heading,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );

        let panel = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .padding(LogicalEdges::all(px(14.0)))
                    .gap(px(0.0), px(12.0)),
            )
            .mount(&mut ctx, canvas);

        let row = ctx.mount_box(
            panel,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(14.0), px(0.0)),
            VisualStyle::default(),
        );
        Button::new("Rest Glass")
            .tone(ButtonTone::Glass)
            .size(ControlSize::Md)
            .mount(&mut ctx, row);
        let hover_btn = Button::new("Live Hovered (1.35x Rim)")
            .tone(ButtonTone::Glass)
            .size(ControlSize::Md)
            .mount(&mut ctx, row);
        Button::new("Primary Action")
            .tone(ButtonTone::Primary)
            .size(ControlSize::Md)
            .mount(&mut ctx, row);
        Button::new("Keyboard Focus Ring")
            .tone(ButtonTone::Glass)
            .size(ControlSize::Md)
            .focused_ring(true)
            .mount(&mut ctx, row);
        Button::new("Submitting")
            .tone(ButtonTone::Buy)
            .size(ControlSize::Md)
            .loading(true)
            .mount(&mut ctx, row);

        let form_row = ctx.mount_box(
            panel,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(14.0), px(0.0)),
            VisualStyle::default(),
        );
        let (_, text_node) = TextInput::new("BTC-PERP 94,284.5")
            .leading_icon(IconName::Search)
            .clearable(true)
            .width(px(280.0))
            .mount_with(&mut ctx, form_row, |_| {}, |_| {});
        TextInput::new("secret-token")
            .leading_icon(IconName::Lock)
            .password(true)
            .width(px(180.0))
            .mount(&mut ctx, form_row);
        Slider::new(0.72).width(px(200.0)).mount(&mut ctx, form_row);
        Switch::new(true)
            .label("Snappy Spring")
            .mount_with(&mut ctx, form_row, || {});

        (hover_btn, text_node)
    };

    headless.step_window(win, 0.0).expect("initial layout");
    let center = |h: &HeadlessApp, node| {
        let g = h
            .window(win)
            .unwrap()
            .tree
            .geometry(node)
            .unwrap()
            .world_rect;
        LogicalPoint::new(
            px(g.origin.x.value() + g.size.width.value() * 0.5),
            px(g.origin.y.value() + g.size.height.value() * 0.5),
        )
    };
    let hp = center(&headless, hover_btn);

    if let Some(w) = headless.window_mut(win) {
        w.interaction.focus.focus(&w.tree, text_node, true);
        w.mark_scene_dirty();
    }
    headless.inject_input(
        win,
        InputKind::Key {
            code: KeyCode::KeyA,
            state: KeyState::Down,
            modifiers: Modifiers::CTRL,
            repeat: false,
            text: None,
        },
    );
    headless.inject_input(
        win,
        InputKind::PointerMove {
            position: hp,
            modifiers: Modifiers::empty(),
        },
    );
    headless.step_window(win, 110.0).expect("settled hover");

    {
        let w = headless.window_mut(win).expect("window");
        let mut ctx = UiContext::new(w, theme);
        let root = ctx.root();
        let _ = Dialog::new("Frosted Overlay Enter (t = 75ms)")
            .description(
                "Synchronized Dual-Kawase backdrop blur fade + 120-deg rim + scale 0.97 -> 1.0.",
            )
            .width(px(420.0))
            .mount_full(&mut ctx, root, || {}, || {}, None);
    }

    let outcome = headless.step_window(win, 75.0).expect("mid enter frame");
    let img = headless.readback(win).expect("readback");
    save_snapshot_png(&img, out_path).expect("save png");
    println!(
        "Rendered {out_path} via {} in {} us | motion_only={}",
        outcome.render_stats.backend_name,
        outcome.render_stats.frame_time_us,
        outcome.motion_only_update,
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_dir = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("target/ui_kit_snapshots");
    std::fs::create_dir_all(out_dir).expect("mkdir");
    render_specimen(
        Appearance::Dark,
        &format!("{out_dir}/specimen_obsidian_dark.png"),
    );
    render_specimen(
        Appearance::Light,
        &format!("{out_dir}/specimen_obsidian_light.png"),
    );
    render_interactive_states(
        Appearance::Dark,
        &format!("{out_dir}/specimen_interactive_states_dark.png"),
    );
    render_interactive_states(
        Appearance::Light,
        &format!("{out_dir}/specimen_interactive_states_light.png"),
    );
}

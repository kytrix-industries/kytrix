use ui_core::{
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    style::LayoutStyle,
};
use ui_kit::{
    controls::{
        button::{Button, ButtonTone, IconButton, SegmentedControl, SegmentedOption},
        feedback::{AlertBanner, AlertTone, Badge, BadgeTone, ProgressBar, RatioBar, Spinner},
        input::TextInput,
        markdown::MarkdownView,
        select::{Select, SelectOption},
        tabs::{TabBar, TabItem, TabStyle},
        toggle::{CheckState, Checkbox, Switch},
    },
    finance::{
        depth_bar::{DepthRow, DepthSide},
        gauge::ArcGauge,
        metric::{FeedStatus, FeedStatusPill},
        numeric::NumericText,
        treemap::{TreemapItem, TreemapTone, TreemapView},
    },
    kit::{
        context::UiContext,
        format::{format_compact_volume, format_percent, format_price},
        icon::IconName,
        surface::{CanvasRoot, GlassPanel, Separator},
    },
    theme::{ControlSize, TextRole, Theme},
};

fn main() {
    let mut app = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = app
        .create_window(
            "ui-kit-gallery",
            LogicalSize::new(px(960.0), px(640.0)),
            ScaleFactor::ONE,
        )
        .expect("window");

    {
        let w = app.window_mut(win).expect("win");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .row()
                .padding(LogicalEdges::all(px(16.0)))
                .gap(px(14.0), px(0.0)),
        );

        let left = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .width(px(440.0))
                    .padding(LogicalEdges::all(px(14.0)))
                    .gap(px(0.0), px(10.0)),
            )
            .mount(&mut ctx, root);

        ctx.mount_text(
            left,
            "Controls",
            TextRole::Heading,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        Button::new("Primary Order")
            .tone(ButtonTone::Primary)
            .leading_icon(IconName::Activity)
            .mount(&mut ctx, left);
        IconButton::new(IconName::Settings, "Settings")
            .size(ControlSize::Sm)
            .mount_with(&mut ctx, left, || {});
        SegmentedControl::new(
            vec![
                SegmentedOption::new("spot", "Spot"),
                SegmentedOption::new("perp", "Perp"),
            ],
            1,
        )
        .mount(&mut ctx, left);
        Checkbox::new("Post Only", CheckState::Checked).mount_with(&mut ctx, left, || {});
        Switch::new(true)
            .label("Reduce Only")
            .mount_with(&mut ctx, left, || {});
        TextInput::new("BTC-PERP")
            .leading_icon(IconName::Search)
            .width(px(260.0))
            .mount(&mut ctx, left);
        Select::new(
            vec![
                SelectOption::new("cross", "Cross"),
                SelectOption::new("iso", "Isolated"),
            ],
            Some(0),
        )
        .width(px(180.0))
        .mount(&mut ctx, left);
        TabBar::new(
            vec![TabItem::new("a", "Positions"), TabItem::new("b", "Orders")],
            0,
        )
        .style(TabStyle::Underline)
        .mount(&mut ctx, left);
        Badge::new("LIVE")
            .tone(BadgeTone::Up)
            .live_dot(true)
            .mount(&mut ctx, left);
        ProgressBar::new(0.68).mount(&mut ctx, left);
        RatioBar::new(0.62).mount(&mut ctx, left);
        Spinner::new(px(14.0)).mount(&mut ctx, left);
        AlertBanner::new("Connected", AlertTone::Success).mount(&mut ctx, left);
        MarkdownView::new("**BTC-PERP** `94,284.50`").mount(&mut ctx, left);

        let right = GlassPanel::new()
            .layout(
                LayoutStyle::default()
                    .column()
                    .flex_grow(1.0)
                    .padding(LogicalEdges::all(px(14.0)))
                    .gap(px(0.0), px(10.0)),
            )
            .mount(&mut ctx, root);

        ctx.mount_text(
            right,
            "Finance",
            TextRole::Heading,
            ctx.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        FeedStatusPill::new(FeedStatus::Connected {
            latency_ms: 8,
            hz: 144,
        })
        .mount(&mut ctx, right);
        NumericText::raw(format_price(94284.5, 2))
            .unit("USDT")
            .mount(&mut ctx, right, LayoutStyle::default());
        NumericText::raw(format_percent(2.34, 2, true))
            .color(ctx.theme.palette.market_up)
            .mount(&mut ctx, right, LayoutStyle::default());
        NumericText::raw(format_compact_volume(4_820_000_000.0)).mount(
            &mut ctx,
            right,
            LayoutStyle::default(),
        );
        Separator::horizontal().mount(&mut ctx, right);
        DepthRow::new("94,285.5", "4.82", "12.40", 0.72, DepthSide::Ask).mount(&mut ctx, right);
        DepthRow::new("94,284.0", "6.14", "18.54", 0.85, DepthSide::Bid).mount(&mut ctx, right);
        let bands = [
            ctx.theme.palette.danger,
            ctx.theme.palette.warning,
            ctx.theme.palette.text_muted,
            ctx.theme.palette.info,
            ctx.theme.palette.market_up,
        ];
        ArcGauge::new(72, "Greed", px(180.0), px(110.0), bands).mount(&mut ctx, right);
        let items = [
            TreemapItem {
                id: "btc".into(),
                title: "BTC".into(),
                subtitle: "+2.4%".into(),
                weight: 60.0,
                tone: TreemapTone::Up,
            },
            TreemapItem {
                id: "eth".into(),
                title: "ETH".into(),
                subtitle: "-0.8%".into(),
                weight: 40.0,
                tone: TreemapTone::Down,
            },
        ];
        TreemapView::new(&items, LogicalSize::new(px(420.0), px(120.0)))
            .mount(&mut ctx, right, None);
    }

    app.step_window(win, 16.0).expect("render gallery");
    let img = app.readback(win).expect("readback");
    if let Some(path) = std::env::args().nth(1) {
        img.save_png(&path).expect("save png");
        println!("saved {path}");
    } else {
        println!("rendered {}x{} gallery", img.width, img.height);
    }
}

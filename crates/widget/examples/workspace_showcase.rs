use std::rc::Rc;

use app_config::{
    widget::{WidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        FollowGroup, InstrumentTabSpec, PaneSpec, SplitOrientation, SplitRatio, WorkspaceEntry,
        WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
};
use i18n::{language::codes::LanguageCode, translate::Translate, translator::types::I18n};
use market_participants_model::{
    identifier::{VenueId, VenueScopeId},
    listing::{
        route::{VenueListingKey, VenueRoute},
        venue::VenueListingId,
    },
    market::selection::InstrumentSelection,
    routing::CapabilityId,
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui_core::{
    headless::{HeadlessApp, HeadlessBackend},
    math::{LogicalEdges, LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::Dispatcher,
    style::{LayoutStyle, ShadowStyle, VisualStyle},
    tree::NodeId,
};
use ui_kit::prelude::*;
use widget::prelude::*;

fn showcase_translate() -> Translate {
    let yaml = "widget:\n  empty:\n    title: Empty Pane\n    hint: Select a widget to mount\n  tab:\n    new: New Tab\n  showcase:\n    candlestick: Candlestick\n    order_book: Order Book\n    watch_list: Watch List\n    news: Macro Wire\nwindow:\n  pane:\n    select_widget: Select Widget\n";
    let i18n = I18n::builder()
        .locale_yaml(LanguageCode::En, yaml)
        .expect("yaml")
        .fallback(LanguageCode::En)
        .build()
        .expect("i18n");
    Translate::new(Rc::new(i18n), LanguageCode::En)
}

fn sym(tag: char) -> InstrumentSelection {
    let raw = format!("listing-id/v1/{}", tag.to_string().repeat(64));
    InstrumentSelection {
        listing: VenueListingKey::new(
            VenueRoute::new(
                VenueId::Binance,
                VenueScopeId::new("usd-m-perp").expect("scope"),
            ),
            VenueListingId::from_identity_value(&raw).expect("id"),
        ),
    }
}

fn format_sym(sel: &InstrumentSelection) -> SmolStr {
    let id = sel.listing.listing_id.as_str();
    let s: &str = id.as_ref();
    if s.ends_with("aaaa") {
        SmolStr::new_static("BTC-PERP")
    } else if s.ends_with("bbbb") {
        SmolStr::new_static("ETH-PERP")
    } else if s.ends_with("cccc") {
        SmolStr::new_static("SOL-PERP")
    } else if s.ends_with("dddd") {
        SmolStr::new_static("AVAX-PERP")
    } else {
        SmolStr::new_static("DOGE-PERP")
    }
}

fn sample_candles(seed: f32, base: f32) -> Vec<OhlcBar> {
    let deltas = [
        1.2f32, 1.8, -0.9, 1.5, 2.3, -1.1, 0.8, 2.7, -0.6, 1.7, -1.9, -0.7, 1.4, 2.1, 0.9, -1.3,
        2.2, 2.9, -1.0, 0.9, 1.9, -0.8, 1.5, 2.1, -1.5, 1.2, 2.0, 1.3, -0.7, 1.8, 2.4, -0.9, 1.4,
        1.1, -1.4, 2.2, 1.5, -0.8, 2.1, 1.3, -0.5, 1.9, 1.2, 1.6,
    ];
    let mut bars = Vec::with_capacity(deltas.len());
    let mut p = base;
    for (i, &d) in deltas.iter().enumerate() {
        let open = p;
        let close = open + d * seed;
        let high = open.max(close) + (0.6 + ((i * 7) % 10) as f32 * 0.12) * seed;
        let low = open.min(close) - (0.5 + ((i * 5) % 10) as f32 * 0.11) * seed;
        let volume = 180.0 + ((i * 83) % 520) as f32 + d.abs() * 90.0;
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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct ShowcaseTabCfg;

impl WidgetConfig for ShowcaseTabCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct ShowcaseCandlestick {
    body_slot: NodeId,
}

impl InstrumentTabWidget for ShowcaseCandlestick {
    type TabConfig = ShowcaseTabCfg;
    type TabWarm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.candlestick"),
        "widget.showcase.candlestick",
        WidgetCategory::Market,
        IconName::Terminal,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::Candlesticks,
    )));

    fn mount_view(body_slot: NodeId, toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        Badge::new("15m")
            .tone(BadgeTone::Accent)
            .mount(&mut ctx.ui, toolbar_slot);
        Badge::new("EMA")
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx.ui, toolbar_slot);
        Self { body_slot }
    }

    fn activate_tab(
        &mut self,
        tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        widget::status::clear_children(&mut ctx.ui, self.body_slot);
        let label = tab
            .selection
            .as_ref()
            .map(format_sym)
            .unwrap_or_else(|| SmolStr::new_static("BTC-PERP"));
        let (seed, base, price_str, delta) = if label == "SOL-PERP" {
            (0.45, 198.40, "214.86", 4.62)
        } else if label == "ETH-PERP" {
            (4.2, 3_320.0, "3,482.10", 2.15)
        } else {
            (32.0, 93_420.0, "94,284.50", 2.48)
        };
        let root = ctx.ui.mount_box(
            self.body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        let top = ctx.ui.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .justify_between()
                .align_center(),
            VisualStyle::default(),
        );
        let left = ctx.ui.mount_box(
            top,
            LayoutStyle::default()
                .row()
                .align_center()
                .gap(px(8.0), px(0.0)),
            VisualStyle::default(),
        );
        ctx.ui.mount_text(
            left,
            label,
            TextRole::PanelTitle,
            ctx.ui.theme.palette.text_primary,
            LayoutStyle::default(),
        );
        NumericText::raw(price_str)
            .role(TextRole::Kpi)
            .color(ctx.ui.theme.palette.text_primary)
            .mount(&mut ctx.ui, left, LayoutStyle::default());
        PriceDelta::percent(delta).mount(&mut ctx.ui, left);
        FeedStatusPill::new(FeedStatus::Connected {
            latency_ms: 8,
            hz: 144,
        })
        .mount(&mut ctx.ui, top);

        let bars = sample_candles(seed, base);
        CandlestickChartView::new(&bars, px(856.0), px(406.0)).mount(&mut ctx.ui, root);
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct ShowcaseOrderBook {
    body_slot: NodeId,
}

impl InstrumentTabWidget for ShowcaseOrderBook {
    type TabConfig = ShowcaseTabCfg;
    type TabWarm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.order_book"),
        "widget.showcase.order_book",
        WidgetCategory::Market,
        IconName::Filter,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::TabbedFollow(InstrumentCapabilitySpec::new(
        CapabilityId::OrderBook,
    )));

    fn mount_view(body_slot: NodeId, toolbar_slot: NodeId, ctx: &mut WidgetContext<'_>) -> Self {
        Badge::new("0.01")
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx.ui, toolbar_slot);
        Self { body_slot }
    }

    fn activate_tab(
        &mut self,
        _tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        widget::status::clear_children(&mut ctx.ui, self.body_slot);
        let col = ctx.ui.mount_box(
            self.body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .padding(LogicalEdges::xy(px(6.0), px(6.0)))
                .gap(px(0.0), px(2.0)),
            VisualStyle::default(),
        );
        let asks = [
            ("215.12", "1,420.5", "8,940", 0.86),
            ("215.08", "980.2", "7,519", 0.72),
            ("215.04", "645.0", "6,539", 0.58),
            ("214.99", "412.8", "5,894", 0.44),
            ("214.94", "310.4", "5,481", 0.31),
            ("214.90", "185.0", "5,171", 0.19),
        ];
        for (p, q, t, f) in asks {
            DepthRow::new(p, q, t, f, DepthSide::Ask).mount(&mut ctx.ui, col);
        }
        let spread = ctx.ui.mount_box(
            col,
            LayoutStyle::default()
                .row()
                .width_percent(1.0)
                .height(px(26.0))
                .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                .justify_between()
                .align_center(),
            VisualStyle::default()
                .with_background(ctx.ui.theme.palette.sunken)
                .with_radius(ctx.ui.theme.radius.control),
        );
        NumericText::raw("214.86")
            .role(TextRole::Kpi)
            .color(ctx.ui.theme.palette.market_up)
            .mount(&mut ctx.ui, spread, LayoutStyle::default());
        ctx.ui.mount_text(
            spread,
            SmolStr::new_static("Spread 0.04 (0.02%)"),
            TextRole::Micro,
            ctx.ui.theme.palette.text_muted,
            LayoutStyle::default(),
        );
        let bids = [
            ("214.86", "240.0", "240", 0.22),
            ("214.82", "510.6", "750", 0.36),
            ("214.78", "720.0", "1,470", 0.51),
            ("214.72", "960.5", "2,431", 0.67),
            ("214.66", "1,280.0", "3,711", 0.81),
            ("214.60", "1,640.2", "5,351", 0.94),
        ];
        for (p, q, t, f) in bids {
            DepthRow::new(p, q, t, f, DepthSide::Bid).mount(&mut ctx.ui, col);
        }
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut TabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct ShowcaseWatchList {
    body_slot: NodeId,
    highlighted: Option<InstrumentSelection>,
}

impl Widget for ShowcaseWatchList {
    type Config = ShowcaseTabCfg;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.watch_list"),
        "widget.showcase.watch_list",
        WidgetCategory::Market,
        IconName::Eye,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::PublishAndHighlight(
        InstrumentCapabilitySpec::new(CapabilityId::Tickers),
    ));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut this = Self {
            body_slot: init.body_slot,
            highlighted: Some(sym('c')),
        };
        this.render(ctx);
        this
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.highlighted = Some(selection.clone());
        self.render(ctx);
        FollowOutcome::Highlighted
    }

    fn config(&self) -> Self::Config {
        ShowcaseTabCfg
    }
}

impl ShowcaseWatchList {
    fn render(&mut self, ctx: &mut WidgetContext<'_>) {
        widget::status::clear_children(&mut ctx.ui, self.body_slot);
        let list = ctx.ui.mount_box(
            self.body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .padding(LogicalEdges::all(px(8.0)))
                .gap(px(0.0), px(3.0)),
            VisualStyle::default(),
        );
        let rows = [
            (sym('a'), "BTC-PERP", "94,284.50", 2.48f64, "4.82B"),
            (sym('b'), "ETH-PERP", "3,482.10", 2.15f64, "2.19B"),
            (sym('c'), "SOL-PERP", "214.86", 4.62f64, "1.64B"),
            (sym('d'), "AVAX-PERP", "41.28", -1.14f64, "412M"),
            (sym('e'), "DOGE-PERP", "0.3842", 6.18f64, "920M"),
        ];
        for (s, name, price, chg, vol) in rows {
            let active = self.highlighted.as_ref() == Some(&s);
            let vis = if active {
                VisualStyle::default()
                    .with_background(ctx.ui.theme.palette.accent_soft)
                    .with_border(px(1.0), ctx.ui.theme.palette.accent_border)
                    .with_radius(ctx.ui.theme.radius.control)
            } else {
                VisualStyle::default().with_radius(ctx.ui.theme.radius.control)
            };
            let row = ctx.ui.mount_box(
                list,
                LayoutStyle::default()
                    .row()
                    .width_percent(1.0)
                    .height(px(28.0))
                    .padding(LogicalEdges::xy(px(8.0), px(0.0)))
                    .justify_between()
                    .align_center(),
                vis,
            );
            ctx.ui.mount_text(
                row,
                SmolStr::new_static(name),
                TextRole::Label,
                if active {
                    ctx.ui.theme.palette.accent
                } else {
                    ctx.ui.theme.palette.text_primary
                },
                LayoutStyle::default().width(px(90.0)),
            );
            NumericText::raw(price)
                .role(TextRole::Numeric)
                .color(ctx.ui.theme.palette.text_primary)
                .mount(&mut ctx.ui, row, LayoutStyle::default());
            PriceDelta::percent(chg).mount(&mut ctx.ui, row);
            ctx.ui.mount_text(
                row,
                SmolStr::new_static(vol),
                TextRole::Micro,
                ctx.ui.theme.palette.text_muted,
                LayoutStyle::default(),
            );
        }
    }
}

struct ShowcaseNews;

impl Widget for ShowcaseNews {
    type Config = ShowcaseTabCfg;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.news"),
        "widget.showcase.news",
        WidgetCategory::Intelligence,
        IconName::Bell,
        WidgetConfigSchemaVersion::V1,
    );

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let col = ctx.ui.mount_box(
            init.body_slot,
            LayoutStyle::default()
                .column()
                .fill()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
            VisualStyle::default(),
        );
        let items = [
            (
                "17:38:12",
                "CME",
                "Solana perpetual basis widens to +14.2% annualized across tier-1 venues",
            ),
            (
                "17:35:44",
                "FED",
                "Treasury yields steady ahead of 10Y auction; risk assets bid into NY close",
            ),
            (
                "17:31:09",
                "ETF",
                "Spot BTC ETF net inflows surpass $480M on third consecutive positive session",
            ),
            (
                "17:24:50",
                "ONCHAIN",
                "Hyperliquid open interest reaches fresh 30-day high at $4.12B",
            ),
        ];
        for (ts, tag, headline) in items {
            let item = ctx.ui.mount_box(
                col,
                LayoutStyle::default()
                    .column()
                    .width_percent(1.0)
                    .gap(px(0.0), px(3.0)),
                VisualStyle::default(),
            );
            let meta = ctx.ui.mount_box(
                item,
                LayoutStyle::default()
                    .row()
                    .align_center()
                    .gap(px(6.0), px(0.0)),
                VisualStyle::default(),
            );
            ctx.ui.mount_text(
                meta,
                SmolStr::new_static(ts),
                TextRole::Micro,
                ctx.ui.theme.palette.text_muted,
                LayoutStyle::default(),
            );
            Badge::new(tag)
                .tone(BadgeTone::Info)
                .mount(&mut ctx.ui, meta);
            ctx.ui.mount_text(
                item,
                SmolStr::new_static(headline),
                TextRole::Body,
                ctx.ui.theme.palette.text_secondary,
                LayoutStyle::default(),
            );
        }
        Self
    }

    fn config(&self) -> Self::Config {
        ShowcaseTabCfg
    }
}

fn render_workspace(appearance: Appearance, out_path: &str) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::WgpuAuto);
    let win = headless
        .create_window(
            "Kytrix Widget Pane Workspace Showcase",
            LogicalSize::new(px(1440.0), px(900.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let theme_sig = ThemeSignal::new(
        &mut headless.app.reactive,
        ThemeConfig {
            appearance,
            ..Default::default()
        },
    );
    let mut host = WidgetHost::new(
        &mut headless.app.reactive,
        rt.handle().clone(),
        Dispatcher::new(),
        theme_sig,
        showcase_translate(),
    );
    host.set_instrument_formatter(format_sym);

    let mut registry = WidgetRegistry::new();
    registry
        .register_tabbed::<ShowcaseCandlestick>()
        .expect("candle");
    registry
        .register_tabbed::<ShowcaseOrderBook>()
        .expect("book");
    registry
        .register_widget::<ShowcaseWatchList>()
        .expect("watch");
    registry.register_widget::<ShowcaseNews>().expect("news");

    let stage_host = {
        let th = host.current_theme(&headless.app.reactive);
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        let canvas = CanvasRoot::mount(
            &mut ui,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
        );
        let amb_a = ui.theme.palette.ambient_primary;
        let amb_b = ui.theme.palette.ambient_secondary;
        ui.mount_box(
            canvas,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(80.0), px(40.0))
                .size(px(380.0), px(200.0)),
            VisualStyle::default().with_shadow(ShadowStyle {
                offset: LogicalPoint::ZERO,
                blur: px(170.0),
                spread: px(40.0),
                color: amb_a,
            }),
        );
        ui.mount_box(
            canvas,
            LayoutStyle::default()
                .absolute()
                .inset_xy(px(920.0), px(520.0))
                .size(px(380.0), px(220.0)),
            VisualStyle::default().with_shadow(ShadowStyle {
                offset: LogicalPoint::ZERO,
                blur: px(180.0),
                spread: px(40.0),
                color: amb_b,
            }),
        );
        ui.mount_box(
            canvas,
            LayoutStyle::default()
                .column()
                .width_percent(1.0)
                .flex_grow(1.0)
                .min_size(px(0.0), px(0.0)),
            VisualStyle::default(),
        )
    };

    let mut p_candle = PaneSpec::tabbed_widget(
        "kytrix.candlestick",
        vec![
            InstrumentTabSpec::with_selection(sym('a'), true),
            InstrumentTabSpec::with_selection(sym('b'), true),
            InstrumentTabSpec::with_selection(sym('c'), false),
        ],
        2,
    );
    p_candle.follow_group = Some(FollowGroup::GROUP_1);

    let mut p_book = PaneSpec::tabbed_widget(
        "kytrix.order_book",
        vec![
            InstrumentTabSpec::with_selection(sym('a'), true),
            InstrumentTabSpec::with_selection(sym('c'), false),
        ],
        1,
    );
    p_book.follow_group = Some(FollowGroup::GROUP_1);
    let book_pane_id = p_book.id.clone();

    let mut p_watch = PaneSpec::widget("kytrix.watch_list", None);
    p_watch.follow_group = Some(FollowGroup::GROUP_1);

    let p_news = PaneSpec::widget("kytrix.news", None);
    let news_pane_id = p_news.id.clone();

    let ws_id = WorkspaceId::new_static("ws-main");
    let doc = WorkspacesDocument {
        schema_version: 1,
        entries: vec![WorkspaceEntry {
            id: ws_id.clone(),
            name: SmolStr::new_static("Perp Trading"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.64).expect("valid"),
                head: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::new(0.64).expect("valid"),
                    head: Box::new(WorkspaceLayout::Pane { pane: p_candle }),
                    tail: Box::new(WorkspaceLayout::Pane { pane: p_watch }),
                }),
                tail: Box::new(WorkspaceLayout::Split {
                    orientation: SplitOrientation::Vertical,
                    ratio: SplitRatio::new(0.56).expect("valid"),
                    head: Box::new(WorkspaceLayout::Pane { pane: p_book }),
                    tail: Box::new(WorkspaceLayout::Pane { pane: p_news }),
                }),
            },
        }],
        active: Some(ws_id),
    };

    let mut manager = {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
        WorkspaceManager::mount(
            window,
            reactive,
            stage_host,
            doc,
            &registry,
            &host,
            FollowMissingTabPolicy::PreviewSlot,
        )
    };

    headless.step_window(win, 16.6).expect("layout pass");
    {
        let (window, reactive) = headless.app.window_and_reactive_mut(win).expect("win");
        manager
            .stage_mut()
            .open_follow_picker(&book_pane_id, window, reactive, &host);
        manager.stage_mut().show_drop_preview_for_showcase(
            &news_pane_id,
            DockZone::Right,
            window,
            reactive,
            &host,
        );
    }
    headless
        .render_and_save_png(win, out_path)
        .expect("render png");
    println!("saved {out_path}");
}

fn main() {
    let out_dir = std::env::args().nth(1).unwrap_or_else(|| String::from("."));
    render_workspace(
        Appearance::Dark,
        &format!("{out_dir}/workspace_obsidian_dark.png"),
    );
    render_workspace(
        Appearance::Light,
        &format!("{out_dir}/workspace_obsidian_light.png"),
    );
}

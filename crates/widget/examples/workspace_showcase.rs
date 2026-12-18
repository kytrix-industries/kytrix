use std::sync::Arc;

use i18n::{catalog::I18n, locale::Locale, translate::Translate};
use market_model::{
    instrument::{InstrumentSelection, ListingKey},
    venue::{CapabilityId, VenueId, VenueRoute},
};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use ui::{
    chart::{BarInstance, ChartContent, ChartLayer},
    controls::feedback::{Badge, BadgeTone},
    finance::{
        depth_bar::{DepthRow, DepthSide},
        metric::{FeedStatus, FeedStatusPill},
        numeric::NumericText,
    },
    headless::{HeadlessApp, HeadlessBackend},
    kit::{context::UiContext, format::format_percent, icon::IconName, surface::CanvasRoot},
    math::{LogicalEdges, LogicalSize, ScaleFactor, px},
    runtime::types::Dispatcher,
    style::{LayoutStyle, VisualStyle},
    theme::{TextRole, ThemeConfig, ThemeSignal},
    tree::NodeId,
};
use widget::{
    contract::{Widget, WidgetContext, WidgetInit},
    descriptor::{InstrumentCapabilitySpec, InstrumentRole, WidgetCategory, WidgetDescriptor},
    follow::{FollowMissingTabPolicy, FollowOutcome},
    header::mount_split_header,
    identity::WidgetId,
    instrument_tabs::{
        InstrumentTabBehavior, InstrumentTabEntry, InstrumentTabSlot, InstrumentTabs,
        InstrumentTabsConfig, InstrumentTabsOptions, InstrumentTabsWarm,
    },
    pane::{tree::DockZone, workspace::WorkspaceManager},
    persistence::{
        FollowGroup, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WidgetConfig, WidgetConfigSchemaVersion, WorkspaceEntry,
        WorkspaceId, WorkspaceLayout, WorkspacesDocument,
    },
    registry::WidgetRegistry,
    services::WidgetHost,
};

fn showcase_translate() -> Translate {
    let yaml = "widget:\n  empty:\n    title: Empty Pane\n    hint: Select a widget to mount\n  tab:\n    new: New Tab\n  showcase:\n    candlestick: Candlestick\n    order_book: Order Book\n    watchlist: Watchlist\n    news: Macro Wire\nwindow:\n  pane:\n    select_widget: Select Widget\n";
    let i18n = I18n::from_yaml(yaml, yaml).expect("i18n");
    Translate::new(Arc::new(i18n), Locale::En)
}

fn sym(symbol: &'static str) -> InstrumentSelection {
    InstrumentSelection::new(ListingKey::new(
        VenueRoute::new(VenueId::Binance, "usd-m-perp"),
        SmolStr::new_static(symbol),
    ))
}

fn sample_candle_chart(seed: f32, base: f32, ctx: &UiContext<'_>) -> ChartContent {
    let deltas = [
        1.2f32, 1.8, -0.9, 1.5, 2.3, -1.1, 0.8, 2.7, -0.6, 1.7, -1.9, -0.7, 1.4, 2.1, 0.9, -1.3,
        2.2, 2.9, -1.0, 0.9, 1.9, -0.8, 1.5, 2.1, -1.5, 1.2, 2.0, 1.3, -0.7, 1.8, 2.4, -0.9, 1.4,
        1.1, -1.4, 2.2, 1.5, -0.8, 2.1, 1.3, -0.5, 1.9, 1.2, 1.6,
    ];
    let mut bars = Vec::with_capacity(deltas.len());
    let (w, h) = (856.0f32, 406.0f32);
    let step = w / deltas.len() as f32;
    let mut p = base;
    let mut raw = Vec::with_capacity(deltas.len());
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for (i, &d) in deltas.iter().enumerate() {
        let open = p;
        let close = open + d * seed;
        let high = open.max(close) + (0.6 + ((i * 7) % 10) as f32 * 0.12) * seed;
        let low = open.min(close) - (0.5 + ((i * 5) % 10) as f32 * 0.11) * seed;
        lo = lo.min(low);
        hi = hi.max(high);
        raw.push((open, high, low, close));
        p = close;
    }
    let span = (hi - lo).max(1.0);
    let map_y = |v: f32| h - ((v - lo) / span) * (h - 24.0) - 12.0;
    for (i, &(open, high, low, close)) in raw.iter().enumerate() {
        let color = ctx.theme.market_color(close >= open);
        let cx = (i as f32 + 0.5) * step;
        bars.push(BarInstance::candle(
            cx,
            step * 0.6,
            map_y(open),
            map_y(close),
            map_y(high),
            map_y(low),
            color,
        ));
    }
    ChartContent {
        layers: vec![ChartLayer::Bars(bars)],
        version: 1,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct ShowcaseTabCfg;

impl WidgetConfig for ShowcaseTabCfg {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct ShowcaseCandlestickBody {
    body_slot: NodeId,
}

impl InstrumentTabBehavior for ShowcaseCandlestickBody {
    type TabConfig = ShowcaseTabCfg;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        ctx: &mut WidgetContext<'_>,
    ) {
        widget::status::clear_children(&mut ctx.ui, self.body_slot);
        let label = tab
            .selection
            .as_ref()
            .map(|sel| sel.listing.symbol.clone())
            .unwrap_or_else(|| SmolStr::new_static("BTC/USDT:USDT"));
        let (seed, base, price_str, delta) = if label == "SOL/USDT:USDT" {
            (0.45, 198.40, "214.86", 4.62)
        } else if label == "ETH/USDT:USDT" {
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
            .role(TextRole::DisplayKpi)
            .color(ctx.ui.theme.palette.text_primary)
            .mount(&mut ctx.ui, left, LayoutStyle::default());
        NumericText::raw(format_percent(delta, 2, true))
            .color(ctx.ui.theme.market_color(delta >= 0.0))
            .mount(&mut ctx.ui, left, LayoutStyle::default());
        FeedStatusPill::new(FeedStatus::Connected {
            latency_ms: 8,
            hz: 144,
        })
        .mount(&mut ctx.ui, top);

        let chart = sample_candle_chart(seed, base, &ctx.ui);
        ctx.ui.mount_chart(
            root,
            chart,
            LayoutStyle::default().size(px(856.0), px(406.0)),
        );
    }

    fn deactivate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct ShowcaseCandlestick {
    tabs: InstrumentTabs<ShowcaseTabCfg, ()>,
    body: ShowcaseCandlestickBody,
}

impl Widget for ShowcaseCandlestick {
    type Config = InstrumentTabsConfig<ShowcaseTabCfg>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.candlestick"),
        "widget.showcase.candlestick",
        WidgetCategory::Market,
        IconName::Terminal,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(InstrumentCapabilitySpec::new(
        CapabilityId::Candlesticks,
    )));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let slots = mount_split_header(&mut ctx.ui, init.header_slot);
        Badge::new("15m")
            .tone(BadgeTone::Accent)
            .mount(&mut ctx.ui, slots.trailing);
        Badge::new("EMA")
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx.ui, slots.trailing);
        let mut body = ShowcaseCandlestickBody {
            body_slot: init.body_slot,
        };
        let tabs = InstrumentTabs::mount(
            slots.leading,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id,
                capability: InstrumentCapabilitySpec::new(CapabilityId::Candlesticks),
                allow_duplicate_instruments: true,
            },
            &mut body,
            ctx,
        );
        Self { tabs, body }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
    }

    fn config(&self) -> Self::Config {
        self.tabs.config()
    }
}

struct ShowcaseOrderBookBody {
    body_slot: NodeId,
}

impl InstrumentTabBehavior for ShowcaseOrderBookBody {
    type TabConfig = ShowcaseTabCfg;
    type TabWarm = ();

    fn activate_tab(
        &mut self,
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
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
                .with_background(ctx.ui.theme.palette.section_card)
                .with_radius(ctx.ui.theme.radius.base),
        );
        NumericText::raw("214.86")
            .role(TextRole::DisplayKpi)
            .color(ctx.ui.theme.palette.market_up)
            .mount(&mut ctx.ui, spread, LayoutStyle::default());
        ctx.ui.mount_text(
            spread,
            SmolStr::new_static("Spread 0.04 (0.02%)"),
            TextRole::Meta,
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
        _tab: &mut InstrumentTabSlot<Self::TabConfig, Self::TabWarm>,
        _ctx: &mut WidgetContext<'_>,
    ) {
    }
}

struct ShowcaseOrderBook {
    tabs: InstrumentTabs<ShowcaseTabCfg, ()>,
    body: ShowcaseOrderBookBody,
}

impl Widget for ShowcaseOrderBook {
    type Config = InstrumentTabsConfig<ShowcaseTabCfg>;
    type Warm = InstrumentTabsWarm<()>;

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.order_book"),
        "widget.showcase.order_book",
        WidgetCategory::Market,
        IconName::Filter,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::Follow(InstrumentCapabilitySpec::new(
        CapabilityId::OrderBook,
    )));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let slots = mount_split_header(&mut ctx.ui, init.header_slot);
        Badge::new("0.01")
            .tone(BadgeTone::Neutral)
            .mount(&mut ctx.ui, slots.trailing);
        let mut body = ShowcaseOrderBookBody {
            body_slot: init.body_slot,
        };
        let tabs = InstrumentTabs::mount(
            slots.leading,
            init.config,
            init.warm,
            InstrumentTabsOptions {
                widget_id: Self::DESCRIPTOR.id,
                capability: InstrumentCapabilitySpec::new(CapabilityId::OrderBook),
                allow_duplicate_instruments: false,
            },
            &mut body,
            ctx,
        );
        Self { tabs, body }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        self.tabs.poll_async(&mut self.body, ctx);
    }

    fn config(&self) -> Self::Config {
        self.tabs.config()
    }
}

struct ShowcaseWatchlist {
    body_slot: NodeId,
    highlighted: Option<InstrumentSelection>,
}

impl Widget for ShowcaseWatchlist {
    type Config = ShowcaseTabCfg;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.watchlist"),
        "widget.showcase.watchlist",
        WidgetCategory::Market,
        IconName::Eye,
        WidgetConfigSchemaVersion::V1,
    )
    .with_instrument_role(InstrumentRole::PublishOnly(InstrumentCapabilitySpec::new(
        CapabilityId::Tickers,
    )));

    fn mount(init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let mut this = Self {
            body_slot: init.body_slot,
            highlighted: Some(sym("SOL/USDT:USDT")),
        };
        this.render(ctx);
        this
    }

    fn on_follow_instrument(
        &mut self,
        _selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        FollowOutcome::Ignored
    }

    fn config(&self) -> Self::Config {
        ShowcaseTabCfg
    }
}

impl ShowcaseWatchlist {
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
            (sym("BTC/USDT:USDT"), "94,284.50", 2.48f64, "4.82B"),
            (sym("ETH/USDT:USDT"), "3,482.10", 2.15f64, "2.19B"),
            (sym("SOL/USDT:USDT"), "214.86", 4.62f64, "1.64B"),
            (sym("AVAX/USDT:USDT"), "41.28", -1.14f64, "412M"),
            (sym("DOGE/USDT:USDT"), "0.3842", 6.18f64, "920M"),
        ];
        for (s, price, chg, vol) in rows {
            let active = self.highlighted.as_ref() == Some(&s);
            let vis = if active {
                VisualStyle::default()
                    .with_background(ctx.ui.theme.palette.accent_soft)
                    .with_border(px(1.0), ctx.ui.theme.palette.accent_border)
                    .with_radius(ctx.ui.theme.radius.base)
            } else {
                VisualStyle::default().with_radius(ctx.ui.theme.radius.base)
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
                s.listing.symbol,
                TextRole::ControlLabel,
                if active {
                    ctx.ui.theme.palette.accent
                } else {
                    ctx.ui.theme.palette.text_primary
                },
                LayoutStyle::default().width(px(112.0)),
            );
            NumericText::raw(price)
                .role(TextRole::Numeric)
                .color(ctx.ui.theme.palette.text_primary)
                .mount(&mut ctx.ui, row, LayoutStyle::default());
            NumericText::raw(format_percent(chg, 2, true))
                .color(ctx.ui.theme.market_color(chg >= 0.0))
                .mount(&mut ctx.ui, row, LayoutStyle::default());
            ctx.ui.mount_text(
                row,
                SmolStr::new_static(vol),
                TextRole::Meta,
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
                TextRole::NumericCompact,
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

fn render_workspace(out_path: &str) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let win = headless
        .create_window(
            "Kytrix Widget Pane Workspace Showcase",
            LogicalSize::new(px(1440.0), px(900.0)),
            ScaleFactor::ONE,
        )
        .expect("win");

    let theme_sig = ThemeSignal::new(headless.reactive_mut(), ThemeConfig::default());
    let host = WidgetHost::new(
        headless.reactive_mut(),
        rt.handle().clone(),
        Dispatcher::new(),
        theme_sig,
        showcase_translate(),
    );

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<ShowcaseCandlestick>()
        .expect("candle");
    registry
        .register_widget::<ShowcaseOrderBook>()
        .expect("book");
    registry
        .register_widget::<ShowcaseWatchlist>()
        .expect("watch");
    registry.register_widget::<ShowcaseNews>().expect("news");

    let stage_host = {
        let th = host.current_theme(headless.reactive());
        let mut ui = UiContext::new(headless.window_mut(win).expect("win"), th);
        let canvas = CanvasRoot::mount(
            &mut ui,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(10.0)))
                .gap(px(0.0), px(8.0)),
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

    let candle_cfg = InstrumentTabsConfig::<ShowcaseTabCfg>::from_tabs(
        vec![
            InstrumentTabEntry::with_selection(sym("BTC/USDT:USDT"), true),
            InstrumentTabEntry::with_selection(sym("ETH/USDT:USDT"), true),
            InstrumentTabEntry::with_selection(sym("SOL/USDT:USDT"), false),
        ],
        2,
    );
    let mut p_candle = PaneSpec::widget(
        "kytrix.candlestick",
        VersionedWidgetConfig::encode(&candle_cfg).ok(),
    );
    p_candle.follow_group = Some(FollowGroup::GROUP_1);

    let book_cfg = InstrumentTabsConfig::<ShowcaseTabCfg>::from_tabs(
        vec![
            InstrumentTabEntry::with_selection(sym("BTC/USDT:USDT"), true),
            InstrumentTabEntry::with_selection(sym("SOL/USDT:USDT"), false),
        ],
        1,
    );
    let mut p_book = PaneSpec::widget(
        "kytrix.order_book",
        VersionedWidgetConfig::encode(&book_cfg).ok(),
    );
    p_book.follow_group = Some(FollowGroup::GROUP_1);
    let book_pane_id = p_book.id.clone();

    let mut p_watch = PaneSpec::widget("kytrix.watchlist", None);
    p_watch.follow_group = Some(FollowGroup::GROUP_1);

    let p_news = PaneSpec::widget("kytrix.news", None);
    let news_pane_id = p_news.id.clone();

    let ws_id = WorkspaceId::new_static("ws-main");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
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
        widget_defaults: Default::default(),
    };

    let mut manager = {
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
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
        let (window, reactive) = headless.window_and_reactive_mut(win).expect("win");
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
    headless.step_window(win, 16.6).expect("render");
    headless
        .readback(win)
        .expect("readback")
        .save_png(out_path)
        .expect("render png");
    println!("saved {out_path}");
}

fn main() {
    let out_dir = std::env::args().nth(1).unwrap_or_else(|| String::from("."));
    render_workspace(&format!("{out_dir}/workspace_graphite_titanium.png"));
}

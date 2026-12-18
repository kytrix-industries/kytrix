use std::{sync::Arc, time::Duration};

use config::schema::{AppConfig, NamedProxyConfig, ProxyProtocol, ProxyRoute};
use data_core::{decimal::parse_decimal, time::UnixMillis};
use i18n::locale::Locale;
use jiff::Timestamp;
use kytrix::{
    app::services::ROUTE_BINANCE,
    selector::{modal::SelectorKind, trading::ActiveTarget},
    settings::search::SettingsPageId,
};
use market_model::{
    error::VenueLoadState,
    instrument::{
        ContractDate, Instrument, InstrumentKind, InstrumentSelection, ListingInfo, ListingKey,
        ListingStatus, OptionKind, QuantityKind,
    },
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
        PredictionOptionSummary,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        HYPERLIQUID_CORE_SPOT, LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, POLYMARKET_PREDICT,
        ScopeDescriptor, VenueId, VenueRoute,
    },
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use ui::{
    controls::scrollbar::{EDGE_INSET_PX, THUMB_EXPANDED_THICKNESS_PX, THUMB_REST_THICKNESS_PX},
    event::{KeyCode, Modifiers},
    kit::icon::IconName,
    math::{LogicalPoint, px},
    tree::NodeId,
};
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter},
    headless::assertions::{assert_no_visible_text_overlap, dom_nodes, find_node_by_a11y},
    persistence::PaneId,
    services::{InstrumentPickerPurpose, InstrumentPickerRequest},
};

use crate::harness::{
    FakeLocalTranslator, TestHarness, find_visible_button_by_text, is_descendant, make_listing,
    perp_caps, spot_caps,
};

#[test]
fn instrument_selector_trading_and_prediction_flows() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let polymarket = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);

    let scopes = vec![
        ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: polymarket.clone(),
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            has_catalog: false,
        },
    ];
    let listings = vec![
        make_listing(binance_spot.clone(), "BTCUSDT", "BTC", InstrumentKind::Spot),
        make_listing(binance_spot.clone(), "ETHUSDT", "ETH", InstrumentKind::Spot),
        make_listing(binance_spot, "SOLUSDT", "SOL", InstrumentKind::Spot),
        make_listing(binance_perp, "BTCUSDT", "BTC", InstrumentKind::Perpetual),
    ];
    h.market.set_catalog(scopes, listings);
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);

    let picked: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let picked_cb = Arc::clone(&picked);
    let _handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(move |sel| {
            *picked_cb.lock() = Some(sel);
        }),
    );
    h.step_ms(16.0);
    assert_eq!(h.shell.selector_modal().kind(), Some(SelectorKind::Trading));

    {
        let trading = h
            .shell
            .selector_modal_mut()
            .trading_mut()
            .expect("trading selector");
        trading.set_query(SmolStr::new_static("eth"));
        assert_eq!(trading.filtered_listings().len(), 1);
        assert_eq!(
            trading.filtered_listings()[0].key.symbol.as_str(),
            "ETH/USDT"
        );
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.selector_modal().is_open());
    assert_eq!(
        picked.lock().as_ref().map(|s| s.listing.symbol.as_str()),
        Some("ETH/USDT")
    );

    let auto_close_handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::AddTab,
        },
        Box::new(|_| {}),
    );
    h.step_ms(16.0);
    assert!(h.shell.selector_modal().is_open());
    drop(auto_close_handle);
    h.step_ms(16.0);
    assert!(!h.shell.selector_modal().is_open());

    let ev_ref = PredictionEventRef {
        route: polymarket,
        event_id: SmolStr::new_static("fed-rate-cut-2026"),
    };
    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    h.market.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events: vec![PredictionEventCard {
                event: ev_ref.clone(),
                title: SmolStr::new_static("Will the Fed cut rates in July 2026?"),
                category: cat_macro.clone(),
                options: vec![
                    PredictionOptionSummary {
                        label: SmolStr::new_static("Yes"),
                        probability: Some(parse_decimal("0.64").expect("dec")),
                    },
                    PredictionOptionSummary {
                        label: SmolStr::new_static("No"),
                        probability: Some(parse_decimal("0.36").expect("dec")),
                    },
                ],
                volume: Some(parse_decimal("4200000").expect("dec")),
                liquidity: Some(parse_decimal("850000").expect("dec")),
                end_time: UnixMillis::new(1_785_500_000_000),
            }],
            categories: vec![cat_macro],
            next_cursor: None,
        }),
    );

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    h.shell.services().ai_translator.set_custom_backend(
        SmolStr::new_static("fake-hy-mt2"),
        Arc::new(FakeLocalTranslator),
    );

    let pred_picked: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let pred_cb = Arc::clone(&pred_picked);
    let _pred_handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(move |sel| {
            *pred_cb.lock() = Some(sel);
        }),
    );
    assert_eq!(
        h.shell.selector_modal().kind(),
        Some(SelectorKind::Prediction)
    );
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .is_some_and(|p| p.cards().len() == 1)
    });

    let started = {
        let services = h.shell.services().clone();
        let tr = h.shell.host().language.translate().clone();
        let pred = h
            .shell
            .selector_modal_mut()
            .prediction_mut()
            .expect("prediction selector");
        pred.start_translation(&services, &tr)
    };
    assert!(started);
    let ev_check = ev_ref.clone();
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .and_then(|p| p.translated_title(&ev_check))
            .is_some()
    });
    let translated = h
        .shell
        .selector_modal()
        .prediction()
        .expect("pred")
        .translated_title(&ev_ref)
        .expect("translated title")
        .clone();
    assert!(translated.starts_with("[zh-CN] "));

    h.shell
        .selector_modal_mut()
        .prediction_mut()
        .expect("pred")
        .select_event(ev_ref);
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    h.step_ms(16.0);
    assert!(!h.shell.selector_modal().is_open());
    assert_eq!(
        pred_picked
            .lock()
            .as_ref()
            .map(|s| s.listing.symbol.as_str()),
        Some("fed-rate-cut-2026")
    );
}

#[test]
fn candlestick_add_tab_picker_stays_open_selects_symbol_and_drags_tab_out() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let ws_id = widget::persistence::WorkspaceId::generate();
    let pane_id = PaneId::generate();
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Chart Desk"),
            layout: widget::persistence::WorkspaceLayout::Pane {
                pane: widget::persistence::PaneSpec {
                    id: pane_id,
                    content: widget::persistence::PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.candlestick"),
                        config: None,
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };
    let mut h = TestHarness::build_with_document(false, None, fixed, Some(doc));

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let scopes = vec![ScopeDescriptor {
        route: binance_spot.clone(),
        capabilities: spot_caps(),
        has_catalog: true,
    }];
    let listings = vec![
        make_listing(binance_spot.clone(), "BTCUSDT", "BTC", InstrumentKind::Spot),
        make_listing(binance_spot.clone(), "ETHUSDT", "ETH", InstrumentKind::Spot),
    ];
    h.market.set_catalog(scopes, listings);
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market.state.write().timeframes.insert(
        binance_spot.clone(),
        vec![
            market_model::market::TimeFrame::Minute1,
            market_model::market::TimeFrame::Minute15,
            market_model::market::TimeFrame::Hour1,
            market_model::market::TimeFrame::Hour4,
        ],
    );
    h.market
        .state
        .write()
        .adjustments
        .insert(binance_spot, vec![market_model::market::Adjustment::None]);
    for _ in 0..5 {
        h.step_ms(16.0);
    }

    let first_pane = h.shell.manager().stage().pane_ids()[0].clone();
    let add_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_node_by_a11y(win, accesskit::Role::Button, "Add instrument tab")
            .expect("add tab btn")
            .id
    };
    h.click_node(add_btn);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.selector_modal().is_open());

    let sym_btn_pos = {
        let win = h.headless.window(h.win_id).expect("win");
        let node = find_node_by_a11y(win, accesskit::Role::Button, "Select instrument")
            .expect("candlestick symbol selector");
        LogicalPoint::new(
            px(node.x + node.width * 0.5),
            px(node.y + node.height * 0.5),
        )
    };
    h.pointer_down(sym_btn_pos);
    h.pointer_up(sym_btn_pos);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.selector_modal().is_open());
    assert_eq!(h.shell.selector_modal().kind(), Some(SelectorKind::Trading));

    {
        let trading = h
            .shell
            .selector_modal_mut()
            .trading_mut()
            .expect("trading selector");
        trading.set_query(SmolStr::new_static("btc"));
        assert!(!trading.filtered_listings().is_empty());
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.selector_modal().is_open());

    let (tab2_center, drop_pt) = {
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&first_pane)
            .expect("chrome");
        let win = h.headless.window(h.win_id).expect("win");
        let tabs: Vec<_> = dom_nodes(win)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_descendant(win, n.id, chrome.header_slot)
            })
            .collect();
        assert_eq!(tabs.len(), 2);
        let tab2_pill = tabs[1].id;
        let tab2_rect = win.node_geometry(tab2_pill).expect("tab2 rect").world_rect;
        let pane_node = h
            .shell
            .manager()
            .stage()
            .pane_container(&first_pane)
            .expect("pane container");
        let pane_rect = win.node_geometry(pane_node).expect("pane rect").world_rect;
        (
            tab2_rect.center(),
            LogicalPoint::new(
                px(pane_rect.origin.x.0 + pane_rect.size.width.0 * 0.9),
                px(pane_rect.origin.y.0 + pane_rect.size.height.0 * 0.5),
            ),
        )
    };
    h.pointer_down(tab2_center);
    h.step_ms(16.0);
    h.move_pointer(LogicalPoint::new(
        px(tab2_center.x.0 + 40.0),
        px(tab2_center.y.0 + 30.0),
    ));
    h.step_ms(16.0);
    h.move_pointer(drop_pt);
    h.step_ms(16.0);
    h.pointer_up(drop_pt);
    for _ in 0..30 {
        h.step_ms(16.6);
    }
    assert_eq!(h.shell.manager().stage().pane_count(), 2);
}

#[test]
fn normalized_instrument_selector_and_tab_header_end_to_end_all_venues() {
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let hl_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let hl_out = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core");
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let okx_inverse_inst = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
    };
    let okx_future_inst = Instrument::Future {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: ContractDate::new(2026, 12, 25).expect("date"),
    };
    let okx_option_inst = Instrument::Option {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
        expiry: ContractDate::new(2026, 12, 25).expect("date"),
        strike: parse_decimal("100000.00").expect("dec"),
        option_kind: OptionKind::Call,
    };
    let hl_spot_inst = Instrument::Spot {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let hl_perp_inst = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let hl_out_inst = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 100k?"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let lb_us_inst = Instrument::Spot {
        base: SmolStr::new_static("AAPL"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };

    let listings = vec![
        make_listing(binance_spot.clone(), "BTCUSDT", "BTC", InstrumentKind::Spot),
        make_listing(
            binance_perp.clone(),
            "BTCUSDT",
            "BTC",
            InstrumentKind::Perpetual,
        ),
        make_listing(okx_spot.clone(), "ETH-USDT", "ETH", InstrumentKind::Spot),
        ListingInfo {
            key: okx_inverse_inst.listing_key(okx_swap.clone()),
            instrument: okx_inverse_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USD-SWAP"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("100").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: okx_future_inst.listing_key(okx_swap.clone()),
            instrument: okx_future_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USDT-261225"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: okx_option_inst.listing_key(okx_swap.clone()),
            instrument: okx_option_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USD-261225-100000-C"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: hl_spot_inst.listing_key(hl_spot.clone()),
            instrument: hl_spot_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("@107"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("0.01").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: hl_perp_inst.listing_key(hl_perp.clone()),
            instrument: hl_perp_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("0.001").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: hl_out_inst.listing_key(hl_out.clone()),
            instrument: hl_out_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("#291030"),
            price_tick: parse_decimal("0.0001").expect("dec"),
            qty_step: parse_decimal("0.01").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::OutcomeShares,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: lb_us_inst.listing_key(lb_us.clone()),
            instrument: lb_us_inst,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static("Apple Inc. - Common Stock")),
            native_symbol: SmolStr::new_static("AAPL.US"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
    ];
    for listing in &listings {
        assert_eq!(listing.key.symbol, listing.unified_symbol());
    }
    let scopes = vec![
        ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_spot,
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_spot,
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_perp,
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_out.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: lb_us.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
    ];

    let fixed = "2026-07-15T14:30:00Z".parse::<Timestamp>().expect("ts");
    let pane_id = PaneId::new_static("pane-e2e");
    let tab_id = widget::persistence::TabId::new_static("tab-e2e");
    let initial_sel =
        InstrumentSelection::new(ListingKey::new(binance_perp.clone(), "BTC/USDT:USDT"));
    let initial_tabs = widget::instrument_tabs::InstrumentTabsConfig::from_tabs(
        vec![widget::instrument_tabs::InstrumentTabEntry {
            id: tab_id,
            selection: Some(initial_sel),
            pinned: true,
            config: widget::instrument_tabs::DefaultTabConfig,
        }],
        0,
    );
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(widget::persistence::WorkspaceId::new_static("ws-e2e")),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: widget::persistence::WorkspaceId::new_static("ws-e2e"),
            name: SmolStr::new_static("E2E"),
            layout: widget::persistence::WorkspaceLayout::Pane {
                pane: widget::persistence::PaneSpec {
                    id: pane_id.clone(),
                    content: widget::persistence::PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.candlestick"),
                        config: Some(
                            widget::persistence::VersionedWidgetConfig::encode(&initial_tabs)
                                .expect("initial tabs"),
                        ),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut h = TestHarness::build_with_document(false, None, fixed, Some(doc));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let first_tab_label = |h: &TestHarness| -> String {
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        let win = h.headless.window(h.win_id).expect("win");
        dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_descendant(win, n.id, chrome.header_slot)
            })
            .and_then(|n| n.a11y_label)
            .expect("tab label")
    };

    assert_eq!(first_tab_label(&h), "BTC/USDT:USDT · 1m");

    h.market.set_catalog(scopes, listings);
    for route in [&binance_perp, &okx_swap, &lb_us] {
        h.market.state.write().timeframes.insert(
            route.clone(),
            vec![
                market_model::market::TimeFrame::Minute1,
                market_model::market::TimeFrame::Minute15,
            ],
        );
        h.market
            .state
            .write()
            .adjustments
            .insert(route.clone(), vec![market_model::market::Adjustment::None]);
    }
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Hyperliquid, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Longbridge, VenueLoadState::Loaded);
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    assert_eq!(first_tab_label(&h), "BTC/USDT:USDT · 1m");

    let (coins_pt, header_slot) = {
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        let win = h.headless.window(h.win_id).expect("win");
        let pick_btns: Vec<_> = dom_nodes(win)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Button)
                    && n.a11y_label.as_deref() == Some("Select instrument")
            })
            .collect();
        assert_eq!(pick_btns.len(), 1);
        assert!(is_descendant(win, pick_btns[0].id, chrome.header_slot));
        let tab_pill = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_descendant(win, n.id, chrome.header_slot)
            })
            .expect("tab pill")
            .id;
        let mut stack = vec![tab_pill];
        let mut saw_binance = false;
        let mut saw_coins = false;
        while let Some(node) = stack.pop() {
            if let Some(img) = win.image_content(node) {
                if img.resource_id == IconName::BrandBinance.resource_id() {
                    saw_binance = true;
                }
                if img.resource_id == IconName::Coins.resource_id() {
                    saw_coins = true;
                }
            }
            for &ch in win.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        assert!(saw_binance);
        assert!(saw_coins);
        (
            LogicalPoint::new(
                px(pick_btns[0].x + pick_btns[0].width * 0.5),
                px(pick_btns[0].y + pick_btns[0].height * 0.5),
            ),
            chrome.header_slot,
        )
    };

    h.pointer_down(coins_pt);
    h.pointer_up(coins_pt);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.selector_modal().is_open());
    assert_eq!(h.shell.selector_modal().kind(), Some(SelectorKind::Trading));
    let check_visible = |win: &ui::app::Window| -> Vec<String> {
        dom_nodes(win)
            .into_iter()
            .filter(|n| n.visible)
            .filter_map(|n| n.text)
            .collect()
    };
    let visible_perp = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_perp.iter().any(|t| t == "BTC/USDT:USDT"));
    assert!(visible_perp.iter().any(|t| t == "PERP"));
    let expected_summary = h
        .shell
        .selector_modal()
        .trading()
        .expect("trading")
        .selection_summary();
    assert!(expected_summary.starts_with("BTC/USDT:USDT · Binance / "));
    assert!(visible_perp.iter().any(|t| t == expected_summary.as_str()));
    assert!(!visible_perp.iter().any(|t| t.contains("BTCUSDT")));

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(binance_spot);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let visible_spot = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_spot.iter().any(|t| t == "BTC/USDT"));
    assert!(visible_spot.iter().any(|t| t == "SPOT"));
    assert!(!visible_spot.iter().any(|t| t.contains("BTCUSDT")));

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(okx_swap.clone());
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let visible_okx = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_okx.iter().any(|t| t == "BTC/USD:BTC"));
    assert!(visible_okx.iter().any(|t| t == "BTC/USDT:USDT-261225"));
    assert!(
        visible_okx
            .iter()
            .any(|t| t == "BTC/USD:BTC-261225-100000-C")
    );
    assert!(visible_okx.iter().any(|t| t == "PERP"));
    assert!(visible_okx.iter().any(|t| t == "FUT"));
    assert!(visible_okx.iter().any(|t| t == "OPT"));
    for forbidden in ["BTC-USD-SWAP", "BTC-USDT-261225", "BTC-USD-261225-100000-C"] {
        assert!(!visible_okx.iter().any(|t| t.contains(forbidden)));
    }

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(hl_out);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let visible_hl = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_hl.iter().any(|t| t == "BTC > 100k? (Yes)"));
    assert!(visible_hl.iter().any(|t| t == "OUTCOME"));
    assert!(!visible_hl.iter().any(|t| t.contains("#291030")));

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(lb_us.clone());
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    let visible_lb = check_visible(h.headless.window(h.win_id).expect("win"));
    assert!(visible_lb.iter().any(|t| t == "AAPL/USD"));
    assert!(visible_lb.iter().any(|t| t == "Apple Inc. - Common Stock"));
    assert!(visible_lb.iter().any(|t| t == "SPOT"));
    assert!(!visible_lb.iter().any(|t| t.contains("AAPL.US")));
    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.set_query(SmolStr::new_static("Apple Inc."));
        assert_eq!(trading.filtered_listings().len(), 1);
        assert_eq!(
            trading.filtered_listings()[0].key.symbol.as_str(),
            "AAPL/USD"
        );
        trading.set_query(SmolStr::new_static("AAPL.US"));
        assert_eq!(trading.filtered_listings().len(), 1);
        assert_eq!(
            trading.filtered_listings()[0].key.symbol.as_str(),
            "AAPL/USD"
        );
        trading.select_scope(okx_swap);
        trading.set_query(SmolStr::new_static("BTC-USD-SWAP"));
        assert_eq!(trading.filtered_listings().len(), 1);
        assert_eq!(
            trading.filtered_listings()[0].key.symbol.as_str(),
            "BTC/USD:BTC"
        );
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.selector_modal().is_open());

    assert_eq!(first_tab_label(&h), "BTC/USD:BTC · 1m");

    let coins_pt_2 = {
        let win = h.headless.window(h.win_id).expect("win");
        let tab_pill = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_descendant(win, n.id, header_slot)
            })
            .expect("tab pill")
            .id;
        let mut stack = vec![tab_pill];
        let mut saw_okx = false;
        while let Some(node) = stack.pop() {
            if let Some(img) = win.image_content(node)
                && img.resource_id == IconName::BrandOkx.resource_id()
            {
                saw_okx = true;
                break;
            }
            for &ch in win.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        assert!(saw_okx);
        let btn = find_node_by_a11y(win, accesskit::Role::Button, "Select instrument")
            .expect("tab coins btn");
        LogicalPoint::new(px(btn.x + btn.width * 0.5), px(btn.y + btn.height * 0.5))
    };

    h.pointer_down(coins_pt_2);
    h.pointer_up(coins_pt_2);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.selector_modal().is_open());
    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.select_scope(lb_us);
        trading.set_query(SmolStr::new_static("AAPL"));
        assert!(!trading.filtered_listings().is_empty());
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    assert_eq!(first_tab_label(&h), "AAPL/USD · 1m");

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("update locale");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        assert!(
            find_node_by_a11y(win, accesskit::Role::Button, "选择标的").is_some(),
            "coins button a11y label must localize to ZhCn"
        );
        let tab_pill = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_descendant(win, n.id, header_slot)
            })
            .expect("tab pill")
            .id;
        let mut stack = vec![tab_pill];
        let mut saw_lb = false;
        while let Some(node) = stack.pop() {
            if let Some(img) = win.image_content(node)
                && img.resource_id == IconName::BrandLongbridge.resource_id()
            {
                saw_lb = true;
                break;
            }
            for &ch in win.children(node).iter().rev() {
                stack.push(ch);
            }
        }
        assert!(saw_lb);
        assert_no_visible_text_overlap(win);
    }
}

#[test]
fn trading_selector_search_all_fields_five_badges_long_description_and_preload_postload_consistency()
 {
    let binance_perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let hl_spot = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_SPOT);
    let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let hl_out = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core");
    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);

    let tab_symbols = [
        "BTC/USDT:USDT",
        "AAPL/USD",
        "HYPE/USDC#107",
        "BTC/USD:BTC-261225-100000-C",
        "BTC > 74456 (Yes)",
    ];
    let tab_routes = [
        binance_perp.clone(),
        lb_us.clone(),
        hl_spot.clone(),
        okx_swap.clone(),
        hl_out.clone(),
    ];

    let pane_id = PaneId::new_static("pane-ob-preload");
    let initial_tabs = widget::instrument_tabs::InstrumentTabsConfig::from_tabs(
        tab_symbols
            .iter()
            .zip(tab_routes.iter())
            .enumerate()
            .map(
                |(idx, (sym, route))| widget::instrument_tabs::InstrumentTabEntry {
                    id: widget::persistence::TabId::new(format!("tab-pre-{idx}")),
                    selection: Some(InstrumentSelection::new(ListingKey::new(
                        route.clone(),
                        *sym,
                    ))),
                    pinned: true,
                    config: widget::instrument_tabs::DefaultTabConfig,
                },
            )
            .collect(),
        0,
    );
    let doc = widget::persistence::WorkspacesDocument {
        schema_version: widget::persistence::WORKSPACES_SCHEMA_VERSION,
        active: Some(widget::persistence::WorkspaceId::new_static(
            "ws-ob-preload",
        )),
        entries: vec![widget::persistence::WorkspaceEntry {
            id: widget::persistence::WorkspaceId::new_static("ws-ob-preload"),
            name: SmolStr::new_static("PreloadConsistency"),
            layout: widget::persistence::WorkspaceLayout::Pane {
                pane: widget::persistence::PaneSpec {
                    id: pane_id.clone(),
                    content: widget::persistence::PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.order_book"),
                        config: Some(
                            widget::persistence::VersionedWidgetConfig::encode(&initial_tabs)
                                .expect("initial tabs"),
                        ),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };

    let fixed = "2026-07-15T14:30:00Z".parse::<Timestamp>().expect("ts");
    let mut h = TestHarness::build_with_document(false, None, fixed, Some(doc));
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let collect_tab_labels = |h: &TestHarness| -> Vec<String> {
        let chrome = h
            .shell
            .manager()
            .stage()
            .pane_chrome_nodes(&pane_id)
            .expect("chrome");
        let win = h.headless.window(h.win_id).expect("win");
        dom_nodes(win)
            .into_iter()
            .filter(|n| {
                n.visible
                    && n.a11y_role == Some(accesskit::Role::Tab)
                    && is_descendant(win, n.id, chrome.header_slot)
            })
            .filter_map(|n| n.a11y_label)
            .collect()
    };

    let labels_before_load = collect_tab_labels(&h);
    assert_eq!(
        labels_before_load,
        tab_symbols
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    );

    let binance_perp_inst = Instrument::Perpetual {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
    };
    let okx_spot_inst = Instrument::Spot {
        base: SmolStr::new_static("ETH"),
        quote: SmolStr::new_static("USDT"),
        disambiguator: None,
    };
    let okx_fut_inst = Instrument::Future {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USDT"),
        settle: SmolStr::new_static("USDT"),
        expiry: ContractDate::new(2026, 12, 25).expect("date"),
    };
    let okx_opt_inst = Instrument::Option {
        base: SmolStr::new_static("BTC"),
        quote: SmolStr::new_static("USD"),
        settle: SmolStr::new_static("BTC"),
        expiry: ContractDate::new(2026, 12, 25).expect("date"),
        strike: parse_decimal("100000.00").expect("dec"),
        option_kind: OptionKind::Call,
    };
    let hl_spot_disambig_inst = Instrument::Spot {
        base: SmolStr::new_static("HYPE"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: Some(SmolStr::new_static("107")),
    };
    let hl_perp_kpepe_inst = Instrument::Perpetual {
        base: SmolStr::new_static("kPEPE"),
        quote: SmolStr::new_static("USDC"),
        settle: SmolStr::new_static("USDC"),
    };
    let hl_out_inst = Instrument::Outcome {
        title: SmolStr::new_static("BTC > 74456"),
        side: SmolStr::new_static("Yes"),
        quote: SmolStr::new_static("USDC"),
        disambiguator: None,
    };
    let lb_aapl_inst = Instrument::Spot {
        base: SmolStr::new_static("AAPL"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    let lb_brk_inst = Instrument::Spot {
        base: SmolStr::new_static("BRK.B"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };

    let long_company_desc = "Berkshire Hathaway Inc. - Class B Common Stock With Very Long Company Name That Must Ellipsize Before Primary Symbol";
    let forbidden_natives = [
        "BTCUSDT",
        "ETH-USDT",
        "BTC-USDT-261225",
        "BTC-USD-261225-100000-C",
        "AAPL.US",
        "BRK.B.US",
        "@107",
        "#291030",
    ];

    let listings = vec![
        ListingInfo {
            key: binance_perp_inst.listing_key(binance_perp.clone()),
            instrument: binance_perp_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTCUSDT"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("0.001").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: okx_spot_inst.listing_key(okx_spot.clone()),
            instrument: okx_spot_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("ETH-USDT"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("0.001").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: okx_fut_inst.listing_key(okx_swap.clone()),
            instrument: okx_fut_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USDT-261225"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: okx_opt_inst.listing_key(okx_swap.clone()),
            instrument: okx_opt_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("BTC-USD-261225-100000-C"),
            price_tick: parse_decimal("0.1").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: Some(parse_decimal("1").expect("dec")),
            quantity_kind: QuantityKind::Contracts,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: hl_spot_disambig_inst.listing_key(hl_spot.clone()),
            instrument: hl_spot_disambig_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("@107"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("0.01").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: hl_perp_kpepe_inst.listing_key(hl_perp.clone()),
            instrument: hl_perp_kpepe_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("kPEPE"),
            price_tick: parse_decimal("0.00001").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: perp_caps(),
        },
        ListingInfo {
            key: hl_out_inst.listing_key(hl_out.clone()),
            instrument: hl_out_inst,
            status: ListingStatus::Trading,
            description: None,
            native_symbol: SmolStr::new_static("#291030"),
            price_tick: parse_decimal("0.0001").expect("dec"),
            qty_step: parse_decimal("0.01").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::OutcomeShares,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: lb_aapl_inst.listing_key(lb_us.clone()),
            instrument: lb_aapl_inst,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static("Apple Inc. - Common Stock")),
            native_symbol: SmolStr::new_static("AAPL.US"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
        ListingInfo {
            key: lb_brk_inst.listing_key(lb_us.clone()),
            instrument: lb_brk_inst,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static(long_company_desc)),
            native_symbol: SmolStr::new_static("BRK.B.US"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        },
    ];
    let scopes = vec![
        ScopeDescriptor {
            route: binance_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_spot,
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: hl_out.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
        ScopeDescriptor {
            route: lb_us.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        },
    ];

    h.market.set_catalog(scopes, listings);
    for venue in [
        VenueId::Binance,
        VenueId::Okx,
        VenueId::Hyperliquid,
        VenueId::Longbridge,
    ] {
        h.market.set_venue_state(venue, VenueLoadState::Loaded);
    }
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    let labels_after_load = collect_tab_labels(&h);
    assert_eq!(labels_after_load, labels_before_load);

    let assert_no_native_leaks = |h: &TestHarness, active_query: Option<&str>| {
        let win = h.headless.window(h.win_id).expect("win");
        for node in dom_nodes(win).into_iter().filter(|n| n.visible) {
            let is_active_search_input = active_query.is_some_and(|q| {
                node.a11y_role == Some(accesskit::Role::TextInput)
                    && node.text.as_deref() == Some(q)
            });
            if !is_active_search_input {
                for txt in [&node.text, &node.a11y_label].into_iter().flatten() {
                    for native in forbidden_natives {
                        assert!(
                            !txt.contains(native),
                            "native_symbol `{native}` leaked into UI node text `{txt}`"
                        );
                    }
                }
            }
            if let Some(tip) = win.tooltip(node.id) {
                for native in forbidden_natives {
                    assert!(
                        !tip.contains(native),
                        "native_symbol `{native}` leaked into tooltip `{tip}`"
                    );
                }
            }
        }
    };
    assert_no_native_leaks(&h, None);

    let coins_pt = {
        let win = h.headless.window(h.win_id).expect("win");
        let btn = find_node_by_a11y(win, accesskit::Role::Button, "Select instrument")
            .expect("coins btn");
        LogicalPoint::new(px(btn.x + btn.width * 0.5), px(btn.y + btn.height * 0.5))
    };
    h.pointer_down(coins_pt);
    h.pointer_up(coins_pt);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.selector_modal().is_open());

    let mut seen_badges: Vec<String> = Vec::new();
    let collect_visible_texts = |h: &TestHarness| -> Vec<String> {
        let win = h.headless.window(h.win_id).expect("win");
        dom_nodes(win)
            .into_iter()
            .filter(|n| n.visible)
            .filter_map(|n| n.text)
            .collect()
    };

    for (route, query, expected_sym, expected_badge) in [
        (&binance_perp, "BTCUSDT", "BTC/USDT:USDT", "PERP"),
        (&okx_swap, "BTC-USDT-261225", "BTC/USDT:USDT-261225", "FUT"),
        (
            &okx_swap,
            "BTC-USD-261225-100000-C",
            "BTC/USD:BTC-261225-100000-C",
            "OPT",
        ),
        (&hl_out, "#291030", "BTC > 74456 (Yes)", "OUTCOME"),
        (&hl_perp, "kPEPE", "kPEPE/USDC:USDC", "PERP"),
        (&hl_perp, "USDC", "kPEPE/USDC:USDC", "PERP"),
        (&lb_us, "AAPL.US", "AAPL/USD", "SPOT"),
        (&lb_us, "Berkshire Hathaway", "BRK.B/USD", "SPOT"),
        (&hl_spot, "@107", "HYPE/USDC#107", "SPOT"),
    ] {
        {
            let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
            trading.select_scope(route.clone());
            trading.set_query(SmolStr::new(query));
            assert_eq!(
                trading.filtered_listings().len(),
                1,
                "query `{query}` expected 1 match"
            );
            assert_eq!(
                trading.filtered_listings()[0].key.symbol.as_str(),
                expected_sym
            );
            assert!(trading.selection_summary().starts_with(expected_sym));
            for native in forbidden_natives {
                assert!(!trading.selection_summary().contains(native));
            }
        }
        for _ in 0..3 {
            h.step_ms(16.0);
        }
        let texts = collect_visible_texts(&h);
        assert!(texts.iter().any(|t| t == expected_sym));
        assert!(texts.iter().any(|t| t == expected_badge));
        if !seen_badges.iter().any(|b| b == expected_badge) {
            seen_badges.push(expected_badge.to_owned());
        }
        assert_no_native_leaks(&h, Some(query));
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
    }

    seen_badges.sort();
    assert_eq!(seen_badges, vec!["FUT", "OPT", "OUTCOME", "PERP", "SPOT"]);

    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.select_scope(lb_us.clone());
        trading.set_query(SmolStr::new_static("BRK.B"));
    }
    for _ in 0..3 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let modal_node = h
            .shell
            .selector_modal()
            .trading()
            .expect("trading")
            .mounted_modal()
            .expect("modal node");
        let modal_texts: Vec<_> = dom_nodes(win)
            .into_iter()
            .filter(|n| n.visible && is_descendant(win, n.id, modal_node) && n.text.is_some())
            .collect();
        let brk_nodes: Vec<_> = modal_texts
            .iter()
            .filter(|n| n.text.as_deref() == Some("BRK.B/USD"))
            .collect();
        assert_eq!(
            brk_nodes.len(),
            1,
            "BRK.B/USD must appear once in row without duplicating base/quote on the right"
        );
        assert!(
            brk_nodes[0].width > 40.0,
            "primary symbol BRK.B/USD must not be truncated by long description, width={}",
            brk_nodes[0].width
        );
        assert!(
            modal_texts
                .iter()
                .any(|n| n.text.as_deref() == Some(long_company_desc))
        );
        assert_no_visible_text_overlap(win);
    }

    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.select_scope(lb_us);
        trading.set_query(SmolStr::new_static("BRK.B.US"));
    }
    for _ in 0..3 {
        h.step_ms(16.0);
    }
    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    h.step_ms(200.0);
    assert!(!h.shell.selector_modal().is_open());
    let labels_after_pick = collect_tab_labels(&h);
    assert_eq!(labels_after_pick[0], "BRK.B/USD");
    assert_no_native_leaks(&h, None);
}

#[test]
fn trading_selector_overlay_scrollbars_drag_and_zero_gutter() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let mut scopes = Vec::new();
    let mut listings = Vec::new();
    let primary_route = VenueRoute::new(VenueId::Binance, "s00");
    let small_route = VenueRoute::new(VenueId::Okx, "small");

    for s in 0..20 {
        let route = if s == 0 {
            primary_route.clone()
        } else {
            VenueRoute::new(VenueId::Binance, format_smolstr!("s{s:02}"))
        };
        scopes.push(ScopeDescriptor {
            route: route.clone(),
            has_catalog: true,
            capabilities: spot_caps(),
        });
        if s == 0 {
            for i in 0..30 {
                let base = format_smolstr!("SYM{i:02}");
                listings.push(make_listing(
                    route.clone(),
                    format_smolstr!("SYM{i:02}USDT").as_str(),
                    base.as_str(),
                    InstrumentKind::Spot,
                ));
            }
        } else {
            listings.push(make_listing(
                route,
                format_smolstr!("ALT{s:02}USDT").as_str(),
                format_smolstr!("ALT{s:02}").as_str(),
                InstrumentKind::Spot,
            ));
        }
    }
    scopes.push(ScopeDescriptor {
        route: small_route.clone(),
        has_catalog: true,
        capabilities: spot_caps(),
    });
    for i in 0..3 {
        let base = format_smolstr!("MINI{i}");
        listings.push(make_listing(
            small_route.clone(),
            format_smolstr!("MINI{i}USDT").as_str(),
            base.as_str(),
            InstrumentKind::Spot,
        ));
    }

    h.market.set_catalog(scopes, listings);
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loaded);

    let _picker = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::OrderBook,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: Some(InstrumentSelection::new(ListingKey::new(
                primary_route,
                "SYM00/USDT",
            ))),
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    let (
        list_host,
        list_thumb,
        list_hit,
        list_host_rect,
        scope_vp,
        scope_thumb,
        scope_hit,
        scope_vp_rect,
    ) = {
        let win = h.headless.window(h.win_id).expect("win");
        let trading = h
            .shell
            .selector_modal()
            .trading()
            .expect("trading selector");
        let list_sb = trading.list_scrollbar().expect("list scrollbar");
        let scope_sb = trading.scope_scrollbar().expect("scope scrollbar");
        assert!(
            list_sb.is_visible(),
            "list scrollbar must be visible for 30 rows"
        );
        assert!(
            scope_sb.is_visible(),
            "scope scrollbar must be visible for 21 scopes"
        );

        let lh = trading.list_host().expect("list host");
        let lh_rect = win.node_screen_rect(lh);
        let l_rect = win
            .node_motion(list_sb.thumb())
            .rect_override()
            .expect("list thumb rect_override");
        assert!(
            (l_rect[2] - THUMB_REST_THICKNESS_PX).abs() < 0.1,
            "list rest thumb width must be {THUMB_REST_THICKNESS_PX}, got {}",
            l_rect[2]
        );
        assert!(
            ((l_rect[0] + l_rect[2]) - (lh_rect.origin.x.0 + lh_rect.size.width.0 - EDGE_INSET_PX))
                .abs()
                < 0.5,
            "list thumb must hug right edge with {EDGE_INSET_PX}px inset"
        );

        let list_children = win.children(lh);
        let rows_slot = list_children[0];
        let rows_rect = win.node_screen_rect(rows_slot);
        assert!(
            (rows_rect.origin.x.0 - lh_rect.origin.x.0).abs() < 0.5
                && (rows_rect.size.width.0 - lh_rect.size.width.0).abs() < 0.5,
            "list_rows_slot must have zero asymmetric right gutter: rows={rows_rect:?}, host={lh_rect:?}"
        );
        let first_row = win.children(rows_slot)[0];
        let row_rect = win.node_screen_rect(first_row);
        assert!(
            (row_rect.origin.x.0 - lh_rect.origin.x.0).abs() < 0.5
                && (row_rect.size.width.0 - lh_rect.size.width.0).abs() < 0.5,
            "listing row must fill full host width without scrollbar gutter: row={row_rect:?}, host={lh_rect:?}"
        );

        let svp = trading.scope_vp().expect("scope vp");
        let svp_rect = win.node_screen_rect(svp);
        let s_rect = win
            .node_motion(scope_sb.thumb())
            .rect_override()
            .expect("scope thumb rect_override");
        assert!(
            (s_rect[2] - THUMB_REST_THICKNESS_PX).abs() < 0.1,
            "scope rest thumb width must be {THUMB_REST_THICKNESS_PX}, got {}",
            s_rect[2]
        );
        assert!(
            ((s_rect[0] + s_rect[2])
                - (svp_rect.origin.x.0 + svp_rect.size.width.0 - EDGE_INSET_PX))
                .abs()
                < 0.5,
            "scope thumb must hug right edge with {EDGE_INSET_PX}px inset"
        );

        (
            lh,
            list_sb.thumb(),
            list_sb.hit_target(),
            lh_rect,
            svp,
            scope_sb.thumb(),
            scope_sb.hit_target(),
            svp_rect,
        )
    };

    let list_hit_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win
            .node_motion(list_hit)
            .rect_override()
            .expect("list hit rect");
        LogicalPoint::new(px(r[0] + r[2] * 0.5), px(r[1] + r[3] * 0.5))
    };
    h.move_pointer(list_hit_center);
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let trading = h.shell.selector_modal().trading().expect("trading");
        let list_sb = trading.list_scrollbar().expect("list sb");
        assert!(list_sb.is_expanded());
        let exp_w = win
            .node_motion(list_thumb)
            .rect_override()
            .expect("expanded list thumb")[2];
        assert!(
            (exp_w - THUMB_EXPANDED_THICKNESS_PX).abs() < 0.2,
            "expanded list thumb width must reach {THUMB_EXPANDED_THICKNESS_PX}, got {exp_w}"
        );
    }

    h.pointer_down(list_hit_center);
    h.step_ms(16.0);
    let list_bottom = LogicalPoint::new(
        list_hit_center.x,
        px(list_host_rect.origin.y.0 + list_host_rect.size.height.0),
    );
    h.move_pointer(list_bottom);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let trading = h.shell.selector_modal().trading().expect("trading");
        let list_sb = trading.list_scrollbar().expect("list sb");
        assert!(
            list_sb.is_dragging(),
            "list scrollbar drag must remain active across rows_slot refreshes"
        );
        assert_eq!(
            trading.scroll_offset(),
            16,
            "100% thumb drag must reach last row offset (30 - 14 = 16)"
        );
        let texts = h.collect_subtree_texts(list_host);
        assert!(
            texts.iter().any(|(_, t)| t == "SYM29/USDT"),
            "last row SYM29/USDT must be rendered at max scroll offset"
        );
    }

    let list_mid = LogicalPoint::new(
        list_hit_center.x,
        px(list_hit_center.y.0 + list_host_rect.size.height.0 * 0.35),
    );
    h.move_pointer(list_mid);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let trading = h.shell.selector_modal().trading().expect("trading");
        assert!(trading.scroll_offset() > 0 && trading.scroll_offset() < 16);
    }
    h.pointer_up(list_mid);
    h.step_ms(16.0);
    assert!(
        !h.shell
            .selector_modal()
            .trading()
            .expect("trading")
            .list_scrollbar()
            .expect("list sb")
            .is_dragging()
    );

    let scope_hit_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win
            .node_motion(scope_hit)
            .rect_override()
            .expect("scope hit rect");
        LogicalPoint::new(px(r[0] + r[2] * 0.5), px(r[1] + r[3] * 0.5))
    };
    h.move_pointer(scope_hit_center);
    h.pointer_down(scope_hit_center);
    h.step_ms(16.0);
    let scope_bottom = LogicalPoint::new(
        scope_hit_center.x,
        px(scope_vp_rect.origin.y.0 + scope_vp_rect.size.height.0),
    );
    h.move_pointer(scope_bottom);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let trading = h.shell.selector_modal().trading().expect("trading");
        let scope_sb = trading.scope_scrollbar().expect("scope sb");
        assert!(scope_sb.is_dragging());
        assert!(trading.scope_scroll_offset() > 0);
        let texts = h.collect_subtree_texts(scope_vp);
        assert!(
            texts.iter().any(|(_, t)| t == "SMALL"),
            "last scope SMALL must be reachable at 100% scope scrollbar drag"
        );
        let _ = scope_thumb;
    }
    h.pointer_up(scope_bottom);
    h.step_ms(16.0);

    {
        let trading = h.shell.selector_modal_mut().trading_mut().expect("trading");
        trading.select_scope(small_route);
    }
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let win = h.headless.window(h.win_id).expect("win");
        let trading = h.shell.selector_modal().trading().expect("trading");
        let list_sb = trading.list_scrollbar().expect("list sb");
        assert!(
            !list_sb.is_visible(),
            "list scrollbar must hide when filtered scope fits"
        );
        assert_eq!(
            win.node_motion(list_sb.thumb()).rect_override(),
            Some([0.0; 4])
        );
    }
}

#[test]
fn prediction_selector_overlay_scrollbar_and_symmetric_gutter() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    h.market.set_catalog(
        vec![ScopeDescriptor {
            route: route.clone(),
            has_catalog: true,
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
        }],
        Vec::new(),
    );
    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);

    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    let events: Vec<PredictionEventCard> = (0..16)
        .map(|i| PredictionEventCard {
            event: PredictionEventRef {
                route: route.clone(),
                event_id: format_smolstr!("ev-{i}"),
            },
            title: format_smolstr!("Prediction Event {i}"),
            category: cat_macro.clone(),
            end_time: UnixMillis::new(1_785_500_000_000),
            volume: None,
            liquidity: None,
            options: vec![PredictionOptionSummary {
                label: SmolStr::new_static("Yes"),
                probability: Some(parse_decimal("0.55").expect("dec")),
            }],
        })
        .collect();

    h.market.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events,
            categories: vec![cat_macro],
            next_cursor: None,
        }),
    );

    let _picker = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    h.wait_until(Duration::from_secs(2), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .is_some_and(|p| p.cards().len() == 16)
    });
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let modal_node = h
        .shell
        .selector_modal()
        .prediction()
        .expect("prediction")
        .mounted_modal()
        .expect("prediction modal");

    let (vp_node, hit_node, outer_rect) = {
        let win = h.headless.window(h.win_id).expect("win");
        let sv = dom_nodes(win)
            .into_iter()
            .find(|n| {
                is_descendant(win, n.id, modal_node)
                    && n.a11y_role == Some(accesskit::Role::ScrollView)
            })
            .expect("prediction ScrollView")
            .id;
        let outer = win.parent(sv).expect("ScrollArea outer");
        let outer_children = win.children(outer);
        assert!(outer_children.len() >= 3);
        let thumb = outer_children[1];
        let hit = outer_children[2];

        let outer_r = win.node_screen_rect(outer);
        let vp_r = win.node_screen_rect(sv);
        let grid = win.children(sv)[0];
        let grid_r = win.node_screen_rect(grid);

        let left_pad = grid_r.origin.x.0 - vp_r.origin.x.0;
        let right_pad =
            (vp_r.origin.x.0 + vp_r.size.width.0) - (grid_r.origin.x.0 + grid_r.size.width.0);
        assert!(
            (left_pad - right_pad).abs() < 0.5 && left_pad.abs() < 0.5,
            "prediction grid must have symmetric zero horizontal gutter: left={left_pad}, right={right_pad}"
        );

        let thumb_r = win
            .node_motion(thumb)
            .rect_override()
            .expect("prediction scrollbar thumb rect");
        assert!(
            (thumb_r[2] - THUMB_REST_THICKNESS_PX).abs() < 0.1,
            "prediction rest thumb width must be {THUMB_REST_THICKNESS_PX}, got {}",
            thumb_r[2]
        );
        assert!(
            ((thumb_r[0] + thumb_r[2])
                - (outer_r.origin.x.0 + outer_r.size.width.0 - EDGE_INSET_PX))
                .abs()
                < 0.5
        );
        (sv, hit, outer_r)
    };

    let hit_center = {
        let win = h.headless.window(h.win_id).expect("win");
        let r = win
            .node_motion(hit_node)
            .rect_override()
            .expect("prediction hit rect");
        LogicalPoint::new(px(r[0] + r[2] * 0.5), px(r[1] + r[3] * 0.5))
    };
    h.move_pointer(hit_center);
    h.pointer_down(hit_center);
    let drag_end = LogicalPoint::new(
        hit_center.x,
        px(outer_rect.origin.y.0 + outer_rect.size.height.0),
    );
    h.move_pointer(drag_end);
    h.pointer_up(drag_end);
    h.step_ms(16.0);
    let scroll_y = h
        .headless
        .window(h.win_id)
        .expect("win")
        .scroll_offset(vp_node)
        .y
        .0;
    assert!(
        scroll_y > 10.0,
        "prediction scrollbar thumb drag must scroll viewport, got y={scroll_y}"
    );
    let _: NodeId = vp_node;
}

#[test]
fn trading_selector_split_picker_unloaded_venue_connect_proxy_route_enter_block_and_inplace_transition()
 {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.proxies.insert(
                SmolStr::new_static("tokyo-socks"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Socks5,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 1080,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            );
            cfg.network.route_overrides.insert(
                SmolStr::new_static(ROUTE_BINANCE),
                ProxyRoute::Named {
                    name: SmolStr::new_static("tokyo-socks"),
                },
            );
            Ok(())
        })
        .expect("seed binance proxy route");

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    h.market.set_venue_load_fixture(
        VenueId::Binance,
        vec![ScopeDescriptor {
            route: binance_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        }],
        vec![make_listing(
            binance_spot,
            "BTCUSDT",
            "BTC",
            InstrumentKind::Spot,
        )],
    );

    let force_handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::ForceOrder,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let modal = h
            .shell
            .selector_modal()
            .trading()
            .expect("trading")
            .mounted_modal()
            .expect("modal");
        let texts: Vec<_> = h
            .collect_subtree_texts(modal)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert!(texts.iter().any(|t| t == "Binance"));
        assert!(texts.iter().any(|t| t == "OKX"));
        assert!(!texts.iter().any(|t| t == "Longbridge"));
        assert!(!texts.iter().any(|t| t == "Polymarket"));
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
    }
    drop(force_handle);
    h.step_ms(16.0);

    let picked: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let picked_cb = Arc::clone(&picked);
    let _handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(move |sel| {
            *picked_cb.lock() = Some(sel);
        }),
    );
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    let modal0 = h
        .shell
        .selector_modal()
        .trading()
        .expect("trading")
        .mounted_modal()
        .expect("modal");
    assert_eq!(
        h.shell
            .selector_modal()
            .trading()
            .expect("trading")
            .active_target(),
        Some(&ActiveTarget::UnloadedVenue(VenueId::Binance))
    );

    {
        let win = h.headless.window(h.win_id).expect("win");
        let search_input = dom_nodes(win)
            .into_iter()
            .find(|n| {
                is_descendant(win, n.id, modal0) && n.a11y_role == Some(accesskit::Role::TextInput)
            })
            .expect("search input node");
        assert!(
            !search_input.visible,
            "search input must be hidden while unloaded venue connect panel is active"
        );
        let texts: Vec<_> = h
            .collect_subtree_texts(modal0)
            .into_iter()
            .map(|(_, t)| t)
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("tokyo-socks")),
            "unloaded venue connect panel must show proxy route: {texts:?}"
        );
        assert_no_visible_text_overlap(win);
    }

    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    h.step_ms(16.0);
    assert!(
        h.shell.selector_modal().is_open(),
        "Enter on unloaded venue must be blocked and keep picker open"
    );
    assert!(picked.lock().is_none());

    let connect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        let label = h
            .shell
            .host()
            .language
            .translate()
            .format("shell.selector.connect_venue", &[("venue", &"Binance")]);
        find_visible_button_by_text(win, modal0, label.as_str()).expect("connect binance btn")
    };
    h.click_node(connect_btn);

    h.wait_until(Duration::from_secs(2), |h| {
        h.shell
            .selector_modal()
            .trading()
            .is_some_and(|t| matches!(t.active_target(), Some(ActiveTarget::Scope(r)) if r.venue == VenueId::Binance))
    });
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let modal_after = h
        .shell
        .selector_modal()
        .trading()
        .expect("trading")
        .mounted_modal()
        .expect("modal");
    assert_eq!(
        modal_after, modal0,
        "transitioning venue to Loaded must patch TradingSelector in-place"
    );
    {
        let win = h.headless.window(h.win_id).expect("win");
        let search_input = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(win, n.id, modal_after)
                    && n.a11y_role == Some(accesskit::Role::TextInput)
            })
            .expect("visible search input");
        assert_eq!(win.focused_node(), Some(search_input.id));
        assert_no_visible_text_overlap(win);
    }

    let net_btn = {
        let okx_row = {
            let win = h.headless.window(h.win_id).expect("win");
            find_visible_button_by_text(win, modal_after, "OKX").or_else(|| {
                dom_nodes(win)
                    .into_iter()
                    .find(|n| {
                        n.visible
                            && is_descendant(win, n.id, modal_after)
                            && n.text.as_deref() == Some("OKX")
                    })
                    .and_then(|n| win.parent(n.id))
            })
        };
        if let Some(row) = okx_row {
            h.click_node(row);
            for _ in 0..4 {
                h.step_ms(16.0);
            }
        }
        let win = h.headless.window(h.win_id).expect("win");
        let net_label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.selector.network_settings");
        find_visible_button_by_text(win, modal_after, net_label.as_str())
            .expect("network settings btn")
    };
    h.click_node(net_btn);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.settings_modal().is_open());
    assert_eq!(
        h.shell.settings_modal().active_page(),
        SettingsPageId::ProxyRoutes
    );
    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.settings_modal().is_open());
    assert!(h.shell.selector_modal().is_open());

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
}

#[test]
fn trading_selector_stacked_longbridge_credentials_save_autoconnect_and_escape_layering() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let lb_aapl = Instrument::Spot {
        base: SmolStr::new_static("AAPL"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    h.market
        .state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    h.market.set_venue_load_fixture(
        VenueId::Longbridge,
        vec![ScopeDescriptor {
            route: lb_us.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        }],
        vec![ListingInfo {
            key: lb_aapl.listing_key(lb_us),
            instrument: lb_aapl,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static("Apple Inc.")),
            native_symbol: SmolStr::new_static("AAPL.US"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        }],
    );

    let picked: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let picked_cb = Arc::clone(&picked);
    let _handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(move |sel| {
            *picked_cb.lock() = Some(sel);
        }),
    );
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_unloaded_venue(VenueId::Longbridge);
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let modal_node = h
        .shell
        .selector_modal()
        .trading()
        .expect("trading")
        .mounted_modal()
        .expect("trading modal");
    let creds_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        let label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.selector.configure_credentials");
        find_visible_button_by_text(win, modal_node, label.as_str())
            .expect("configure credentials btn")
    };
    h.click_node(creds_btn);
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    assert!(h.shell.credentials_modal().is_open());
    assert!(h.shell.selector_modal().is_open());
    assert!(h.shell.has_blocking_overlay());
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        2
    );
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(
        !h.shell.credentials_modal().is_open(),
        "Escape must pop only topmost LongbridgeCredentialsModal"
    );
    assert!(
        h.shell.selector_modal().is_open(),
        "Escape on LongbridgeCredentialsModal must keep TradingSelector open"
    );
    assert!(
        h.shell
            .services()
            .venue_directory
            .needs_credentials(VenueId::Longbridge)
    );

    let creds_btn_2 = {
        let win = h.headless.window(h.win_id).expect("win");
        let label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.selector.configure_credentials");
        find_visible_button_by_text(win, modal_node, label.as_str())
            .expect("configure credentials btn 2")
    };
    h.click_node(creds_btn_2);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.credentials_modal().is_open());
    assert!(h.shell.credentials_modal().auto_connect_on_save());

    let (ak, asc, at, save_btn) = {
        let c = h.shell.credentials_modal();
        (
            c.app_key_node().expect("app key"),
            c.app_secret_node().expect("app secret"),
            c.access_token_node().expect("access token"),
            c.save_button_node().expect("save btn"),
        )
    };
    h.click_node(ak);
    h.type_text("lb_app_key_123");
    h.click_node(asc);
    h.type_text("lb_app_secret_456");
    h.click_node(at);
    h.type_text("lb_access_token_789");
    h.step_ms(16.0);
    h.click_node(save_btn);

    h.wait_until(Duration::from_secs(3), |h| {
        !h.shell.credentials_modal().is_open()
            && h.shell
                .services()
                .venue_directory
                .is_loaded(VenueId::Longbridge)
    });
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    assert!(h.shell.selector_modal().is_open());
    assert_eq!(
        h.shell
            .selector_modal()
            .trading()
            .expect("trading")
            .filtered_listings()
            .len(),
        1
    );
    assert_eq!(
        h.shell
            .selector_modal()
            .trading()
            .expect("trading")
            .filtered_listings()[0]
            .key
            .symbol
            .as_str(),
        "AAPL/USD"
    );

    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.selector_modal().is_open());
    assert_eq!(
        picked.lock().as_ref().map(|s| s.listing.symbol.as_str()),
        Some("AAPL/USD")
    );
}

#[test]
fn prediction_selector_split_picker_unloaded_connect_and_inplace_3col_cards() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let poly_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    h.market.set_venue_load_fixture(
        VenueId::Polymarket,
        vec![ScopeDescriptor {
            route: poly_route.clone(),
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            has_catalog: false,
        }],
        Vec::new(),
    );
    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    let events: Vec<PredictionEventCard> = (0..6)
        .map(|i| PredictionEventCard {
            event: PredictionEventRef {
                route: poly_route.clone(),
                event_id: format_smolstr!("ev-{i}"),
            },
            title: format_smolstr!("Prediction Market Event {i}"),
            category: cat_macro.clone(),
            end_time: UnixMillis::new(1_785_500_000_000),
            volume: Some(parse_decimal("500000").expect("dec")),
            liquidity: Some(parse_decimal("100000").expect("dec")),
            options: vec![PredictionOptionSummary {
                label: SmolStr::new_static("Yes"),
                probability: Some(parse_decimal("0.60").expect("dec")),
            }],
        })
        .collect();
    h.market.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events,
            categories: vec![cat_macro],
            next_cursor: None,
        }),
    );

    let _picker = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    let modal0 = {
        let pred = h
            .shell
            .selector_modal()
            .prediction()
            .expect("prediction selector");
        assert_eq!(
            pred.available_venues(),
            &[VenueId::Polymarket, VenueId::Hyperliquid]
        );
        assert_eq!(pred.active_venue(), Some(VenueId::Polymarket));
        assert!(!pred.is_active_venue_loaded());
        assert!(pred.cards().is_empty());
        assert!(!pred.is_loading());
        pred.mounted_modal().expect("prediction modal")
    };

    assert!(h.key_down(KeyCode::Enter, Modifiers::default()));
    h.step_ms(16.0);
    assert!(
        h.shell.selector_modal().is_open(),
        "Enter on unloaded prediction venue must be blocked"
    );

    let connect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        let label = h
            .shell
            .host()
            .language
            .translate()
            .format("shell.selector.connect_venue", &[("venue", &"Polymarket")]);
        find_visible_button_by_text(win, modal0, label.as_str()).expect("connect polymarket btn")
    };
    h.click_node(connect_btn);

    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .is_some_and(|p| p.is_active_venue_loaded() && p.cards().len() == 6)
    });
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let modal_after = h
        .shell
        .selector_modal()
        .prediction()
        .expect("pred")
        .mounted_modal()
        .expect("modal");
    assert_eq!(
        modal_after, modal0,
        "PredictionSelector must transition from connect card to 3-column event cards in-place"
    );
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));

    let hl_row = {
        let win = h.headless.window(h.win_id).expect("win");
        dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(win, n.id, modal_after)
                    && n.text.as_deref() == Some("Hyperliquid")
            })
            .and_then(|n| win.parent(n.id))
            .expect("hyperliquid left row")
    };
    h.click_node(hl_row);
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    {
        let pred = h.shell.selector_modal().prediction().expect("pred");
        assert_eq!(pred.active_venue(), Some(VenueId::Hyperliquid));
        assert!(!pred.is_active_venue_loaded());
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
    }

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.locale = Locale::ZhCn;
            Ok(())
        })
        .expect("set zh-CN");
    h.sync_config();
    for _ in 0..4 {
        h.step_ms(16.0);
    }
    assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
}

#[test]
fn stacked_longbridge_modal_blocks_escape_while_saving_restores_picker_focus_and_focuses_search_on_save()
 {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let lb_us = VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US);
    let lb_aapl = Instrument::Spot {
        base: SmolStr::new_static("AAPL"),
        quote: SmolStr::new_static("USD"),
        disambiguator: None,
    };
    h.market
        .state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    h.market.set_venue_load_fixture(
        VenueId::Longbridge,
        vec![ScopeDescriptor {
            route: lb_us.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        }],
        vec![ListingInfo {
            key: lb_aapl.listing_key(lb_us),
            instrument: lb_aapl,
            status: ListingStatus::Trading,
            description: Some(SmolStr::new_static("Apple Inc.")),
            native_symbol: SmolStr::new_static("AAPL.US"),
            price_tick: parse_decimal("0.01").expect("dec"),
            qty_step: parse_decimal("1").expect("dec"),
            contract_size: None,
            quantity_kind: QuantityKind::BaseUnits,
            capabilities: spot_caps(),
        }],
    );

    let picked: Arc<Mutex<Option<InstrumentSelection>>> = Arc::new(Mutex::new(None));
    let picked_cb = Arc::clone(&picked);
    let _handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(move |sel| {
            *picked_cb.lock() = Some(sel);
        }),
    );
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_unloaded_venue(VenueId::Longbridge);
    for _ in 0..4 {
        h.step_ms(16.0);
    }

    let modal0 = h
        .shell
        .selector_modal()
        .trading()
        .expect("trading")
        .mounted_modal()
        .expect("trading modal");
    let creds_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        let label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.selector.configure_credentials");
        find_visible_button_by_text(win, modal0, label.as_str()).expect("configure credentials btn")
    };
    h.click_node(creds_btn);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.credentials_modal().is_open());
    assert!(h.shell.selector_modal().is_open());
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        2
    );

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.credentials_modal().is_open());
    assert!(h.shell.selector_modal().is_open());
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        1
    );
    {
        let win = h.headless.window(h.win_id).expect("win");
        let focused = win.focused_node().expect(
            "focus must be restored inside TradingSelector after dismissing credentials modal",
        );
        assert!(
            is_descendant(win, focused, modal0),
            "restored focus {focused:?} must belong to TradingSelector modal {modal0:?}"
        );
    }

    let creds_btn_2 = {
        let win = h.headless.window(h.win_id).expect("win");
        let label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.selector.configure_credentials");
        find_visible_button_by_text(win, modal0, label.as_str())
            .expect("configure credentials btn 2")
    };
    h.click_node(creds_btn_2);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    let (ak, asc, at, save_btn) = {
        let c = h.shell.credentials_modal();
        (
            c.app_key_node().expect("app key"),
            c.app_secret_node().expect("app secret"),
            c.access_token_node().expect("access token"),
            c.save_button_node().expect("save btn"),
        )
    };
    h.click_node(ak);
    h.type_text("lb_app_key_123");
    h.click_node(asc);
    h.type_text("lb_app_secret_456");
    h.click_node(at);
    h.type_text("lb_access_token_789");
    h.step_ms(16.0);

    h.click_node(save_btn);
    h.step_ms(16.0);
    assert!(h.shell.credentials_modal().is_saving());
    let _ = h.key_down(KeyCode::Escape, Modifiers::default());
    assert!(
        h.shell.credentials_modal().is_open(),
        "Escape while saving == true must not close LongbridgeCredentialsModal"
    );
    assert!(
        h.shell.selector_modal().is_open(),
        "Escape while saving == true must not close underlying TradingSelector"
    );
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        2
    );

    h.wait_until(Duration::from_secs(3), |h| {
        !h.shell.credentials_modal().is_open()
            && h.shell
                .services()
                .venue_directory
                .is_loaded(VenueId::Longbridge)
    });
    for _ in 0..10 {
        h.step_ms(16.0);
    }

    assert_eq!(h.market.take_load_calls(), vec![VenueId::Longbridge]);
    assert!(h.shell.selector_modal().is_open());
    let trading = h.shell.selector_modal().trading().expect("trading");
    assert_eq!(trading.mounted_modal(), Some(modal0));
    assert!(matches!(
        trading.active_target(),
        Some(ActiveTarget::Scope(r)) if r.venue == VenueId::Longbridge
    ));
    {
        let win = h.headless.window(h.win_id).expect("win");
        let search_input = dom_nodes(win)
            .into_iter()
            .find(|n| {
                n.visible
                    && is_descendant(win, n.id, modal0)
                    && n.a11y_role == Some(accesskit::Role::TextInput)
            })
            .expect("visible trading search input after Longbridge connect");
        assert_eq!(
            win.focused_node(),
            Some(search_input.id),
            "SearchInput must receive focus after Longbridge credentials save + auto-connect"
        );
    }
}

#[test]
fn prediction_selector_stacked_settings_escape_and_connect_focuses_search() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);

    let poly_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    h.market.set_venue_load_fixture(
        VenueId::Polymarket,
        vec![ScopeDescriptor {
            route: poly_route.clone(),
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
            has_catalog: false,
        }],
        Vec::new(),
    );
    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    h.market.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events: vec![PredictionEventCard {
                event: PredictionEventRef {
                    route: poly_route,
                    event_id: SmolStr::new_static("ev-focus"),
                },
                title: SmolStr::new_static("Focus Verification Event"),
                category: cat_macro.clone(),
                end_time: UnixMillis::new(1_785_500_000_000),
                volume: Some(parse_decimal("500000").expect("dec")),
                liquidity: Some(parse_decimal("100000").expect("dec")),
                options: vec![PredictionOptionSummary {
                    label: SmolStr::new_static("Yes"),
                    probability: Some(parse_decimal("0.60").expect("dec")),
                }],
            }],
            categories: vec![cat_macro],
            next_cursor: None,
        }),
    );

    let _picker = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::generate(),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::PredictionEvents,
                kind_filter: InstrumentKindFilter::Kind(InstrumentKind::Outcome),
                venue_only: None,
            },
            current: None,
            purpose: InstrumentPickerPurpose::ReplaceTab,
        },
        Box::new(|_| {}),
    );
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    let modal0 = h
        .shell
        .selector_modal()
        .prediction()
        .expect("prediction")
        .mounted_modal()
        .expect("prediction modal");

    let net_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        let label = h
            .shell
            .host()
            .language
            .translate()
            .text("shell.selector.network_settings");
        find_visible_button_by_text(win, modal0, label.as_str()).expect("network settings btn")
    };
    h.click_node(net_btn);
    for _ in 0..6 {
        h.step_ms(16.0);
    }
    assert!(h.shell.settings_modal().is_open());
    assert!(h.shell.selector_modal().is_open());
    assert_eq!(
        h.headless
            .window(h.win_id)
            .expect("win")
            .open_overlay_count(),
        2
    );

    assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.settings_modal().is_open());
    assert!(h.shell.selector_modal().is_open());
    {
        let win = h.headless.window(h.win_id).expect("win");
        let focused = win
            .focused_node()
            .expect("focus must be restored inside PredictionSelector after Escape");
        assert!(is_descendant(win, focused, modal0));
    }

    let connect_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        let label = h
            .shell
            .host()
            .language
            .translate()
            .format("shell.selector.connect_venue", &[("venue", &"Polymarket")]);
        find_visible_button_by_text(win, modal0, label.as_str()).expect("connect polymarket btn")
    };
    h.click_node(connect_btn);
    h.wait_until(Duration::from_secs(3), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .is_some_and(|p| p.is_active_venue_loaded() && p.cards().len() == 1)
    });
    for _ in 0..6 {
        h.step_ms(16.0);
    }

    let win = h.headless.window(h.win_id).expect("win");
    let search_input = dom_nodes(win)
        .into_iter()
        .find(|n| {
            n.visible
                && is_descendant(win, n.id, modal0)
                && n.a11y_role == Some(accesskit::Role::TextInput)
        })
        .expect("visible prediction search input after Polymarket connect");
    assert_eq!(
        win.focused_node(),
        Some(search_input.id),
        "PredictionSelector SearchInput must receive focus after connecting venue in-place"
    );
}

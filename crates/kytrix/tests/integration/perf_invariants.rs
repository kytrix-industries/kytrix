use std::{sync::Arc, time::Duration};

use config::schema::{AppConfig, NamedProxyConfig, ProxyProtocol, ProxyRoute};
use data_core::{
    decimal::parse_decimal,
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use i18n::locale::Locale;
use jiff::Timestamp;
use kytrix::app::services::ROUTE_BINANCE;
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentKind, InstrumentSelection, ListingKey},
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
        PredictionOptionSummary,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        OKX_SPOT, OKX_SWAP, POLYMARKET_PREDICT, ScopeDescriptor, VenueId, VenueRoute,
    },
};
use smol_str::{SmolStr, format_smolstr};
use ui::{
    event::{KeyCode, Modifiers},
    math::{LogicalPoint, px},
};
use widget::{
    descriptor::{InstrumentCapabilitySpec, InstrumentKindFilter},
    headless::assertions::{assert_no_visible_text_overlap, dom_nodes},
    instrument_tabs::{DefaultTabConfig, InstrumentTabsConfig},
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, SplitOrientation, SplitRatio, VersionedWidgetConfig,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
    services::{InstrumentPickerPurpose, InstrumentPickerRequest},
};

use crate::harness::{
    TestHarness, find_visible_button_by_text, make_listing, perp_caps, spot_caps,
};

fn ws_metric(
    id: &'static str,
    label: &'static str,
    scope: &'static str,
    state: WsConnectionState,
    rtt_ms: Option<u32>,
) -> WsConnectionMetrics {
    WsConnectionMetrics {
        id: SmolStr::new_static(id),
        label: SmolStr::new_static(label),
        short_label: SmolStr::new_static(label),
        scope: SmolStr::new_static(scope),
        kind: WsMetricKind::ActiveStream,
        state,
        rtt_ms,
        updated_at: UnixMillis::new(1_784_125_800_000).expect("ts"),
    }
}

fn seed_2k_binance_listings(h: &TestHarness) {
    let spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let perp = VenueRoute::new_static(VenueId::Binance, BINANCE_USD_M_PERP);
    let prefixes = ["BTC", "ETH", "SOL", "ADA", "DOGE", "XRP", "AVAX", "LINK"];
    let mut listings = Vec::with_capacity(2_000);
    for i in 0..2_000 {
        let prefix = prefixes[i % prefixes.len()];
        let base = format_smolstr!("{prefix}{i}");
        let is_perp = i % 2 == 1;
        let route = if is_perp { perp.clone() } else { spot.clone() };
        let kind = if is_perp {
            InstrumentKind::Perpetual
        } else {
            InstrumentKind::Spot
        };
        let native = format_smolstr!("{base}USDT");
        listings.push(make_listing(route, native.as_str(), base.as_str(), kind));
    }
    h.market.set_catalog(
        vec![
            ScopeDescriptor {
                route: spot,
                capabilities: spot_caps(),
                has_catalog: true,
            },
            ScopeDescriptor {
                route: perp,
                capabilities: perp_caps(),
                has_catalog: true,
            },
        ],
        listings,
    );
    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
}

#[test]
fn kytrix_steady_idle_shell_frames_zero_layout_zero_redraw_zero_node_churn() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let cfg = VersionedWidgetConfig::encode(&InstrumentTabsConfig::<DefaultTabConfig>::single(
        InstrumentSelection::new(ListingKey::new(binance_spot, "BTC0/USDT")),
    ))
    .expect("encode");

    let ws_id = WorkspaceId::new_static("ws-idle");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Idle"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::HALF,
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: PaneId::new_static("p-idle-1"),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.candlestick"),
                            config: Some(cfg),
                        },
                        follow_group: None,
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec::widget("kytrix.watchlist", None),
                }),
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut h = TestHarness::build_with_document(false, None, fixed, Some(doc));
    let _ = h.market_ws_tx.send(Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(22),
        ),
        ws_metric(
            "okx:swap",
            "OKX",
            "swap",
            WsConnectionState::Connected,
            Some(31),
        ),
    ]));
    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(15),
    )));

    for _ in 0..30 {
        let _ = h.step_ms(16.6);
    }

    let baseline_nodes = h.headless.window(h.win_id).expect("win").live_node_count();
    let baseline_rebuilds = h.headless.batch_rebuilds(h.win_id);
    let mut non_idle_frames = 0u64;
    let mut layout_frames = 0u64;
    let mut paint_frames = 0u64;
    let mut node_churn = 0u64;

    for _ in 0..24 {
        {
            let (win, reactive) = h
                .headless
                .window_and_reactive_mut(h.win_id)
                .expect("window");
            let _ = h.shell.tick_frame(win, reactive, 0.0166);
        }
        let out = h.headless.step_window(h.win_id, 16.6).expect("step window");
        if !out.idle {
            non_idle_frames += 1;
        }
        if out.did_layout {
            layout_frames += 1;
        }
        if out.did_paint {
            paint_frames += 1;
        }
        let cur_nodes = h.headless.window(h.win_id).expect("win").live_node_count();
        node_churn = node_churn.max(cur_nodes.abs_diff(baseline_nodes) as u64);
    }
    let batch_rebuilds = h
        .headless
        .batch_rebuilds(h.win_id)
        .saturating_sub(baseline_rebuilds);

    assert_eq!(non_idle_frames, 0, "kytrix_steady_idle_frames_must_be_idle");
    assert_eq!(layout_frames, 0, "kytrix_steady_idle_frames_zero_layout");
    assert_eq!(paint_frames, 0, "kytrix_steady_idle_frames_zero_paint");
    assert_eq!(node_churn, 0, "kytrix_steady_idle_frames_zero_node_churn");
    assert_eq!(
        batch_rebuilds, 0,
        "kytrix_steady_idle_frames_zero_batch_rebuilds"
    );
}

#[test]
fn kytrix_statusbar_cloud_and_identical_venue_rtt_zero_dom_mutations() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 720.0);

    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    let _ = h.market_ws_tx.send(Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(20),
        ),
        ws_metric(
            "binance:usdm",
            "Binance",
            "usd-m",
            WsConnectionState::Connected,
            Some(70),
        ),
        ws_metric(
            "okx:swap",
            "OKX",
            "swap",
            WsConnectionState::Connected,
            Some(30),
        ),
    ]));
    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(15),
    )));
    for _ in 0..8 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.statusbar().connection_popover_open());

    let theme = h.shell.host().current_theme(h.headless.reactive());
    let tr = h.shell.host().language.translate().clone();
    let chips_before = h.shell.statusbar().right_slot_chip_nodes();
    let div_before = h.shell.statusbar().right_slot_divider_node();
    let sum_before = h.shell.statusbar().right_slot_summary_node();
    let nodes_before = h.headless.window(h.win_id).expect("win").live_node_count();
    let rebuilds_before = h.headless.batch_rebuilds(h.win_id);

    for rtt in [18, 25, 42, 55, 12] {
        let _ = h.kytrix_ws_tx.send(Some(ws_metric(
            "kytrix:ws",
            "Kytrix",
            "cloud",
            WsConnectionState::Connected,
            Some(rtt),
        )));
        let dirty = {
            let win = h.headless.window_mut(h.win_id).expect("win");
            h.shell.statusbar_mut().sync(win, &theme, &tr)
        };
        assert!(
            !dirty,
            "kytrix_cloud_normal_rtt_closed_popover_zero_statusbar_dom_mutations: rtt={rtt}"
        );
        let out = h.headless.step_window(h.win_id, 16.0).expect("step");
        assert!(!out.did_layout && !out.did_paint);
    }

    for spot_rtt in [24, 45, 58, 69] {
        let _ = h.market_ws_tx.send(Arc::from(vec![
            ws_metric(
                "binance:spot",
                "Binance",
                "spot",
                WsConnectionState::Connected,
                Some(spot_rtt),
            ),
            ws_metric(
                "binance:usdm",
                "Binance",
                "usd-m",
                WsConnectionState::Connected,
                Some(70),
            ),
            ws_metric(
                "okx:swap",
                "OKX",
                "swap",
                WsConnectionState::Connected,
                Some(30),
            ),
        ]));
        let dirty = {
            let win = h.headless.window_mut(h.win_id).expect("win");
            h.shell.statusbar_mut().sync(win, &theme, &tr)
        };
        assert!(
            !dirty,
            "kytrix_identical_aggregated_venue_rtt_zero_dom_mutations: spot_rtt={spot_rtt}"
        );
        let out = h.headless.step_window(h.win_id, 16.0).expect("step");
        assert!(!out.did_layout && !out.did_paint);
    }

    assert_eq!(h.shell.statusbar().right_slot_chip_nodes(), chips_before);
    assert_eq!(h.shell.statusbar().right_slot_divider_node(), div_before);
    assert_eq!(h.shell.statusbar().right_slot_summary_node(), sum_before);
    assert_eq!(
        h.headless.window(h.win_id).expect("win").live_node_count(),
        nodes_before
    );
    assert_eq!(h.headless.batch_rebuilds(h.win_id), rebuilds_before);
}

#[test]
fn kytrix_selectors_preserve_modal_shell_root_node_id_across_switches_and_2k_filter() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 800.0);

    seed_2k_binance_listings(&h);
    let okx_spot = VenueRoute::new_static(VenueId::Okx, OKX_SPOT);
    h.market.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: okx_spot.clone(),
            capabilities: spot_caps(),
            has_catalog: true,
        }],
        vec![make_listing(
            okx_spot,
            "BTC-USDT",
            "BTC",
            InstrumentKind::Spot,
        )],
    );

    let trading_handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::new_static("inv-trading"),
            tab_id: None,
            capability: InstrumentCapabilitySpec {
                required_capability: CapabilityId::Candlesticks,
                kind_filter: InstrumentKindFilter::All,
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

    let trading_modal_root = h
        .shell
        .selector_modal()
        .trading()
        .expect("trading")
        .mounted_modal()
        .expect("trading modal root");

    for q in ["BTC", "ETH", "SOL", "ADA", ""] {
        h.shell
            .selector_modal_mut()
            .trading_mut()
            .expect("trading")
            .set_query(SmolStr::new(q));
        h.step_ms(16.0);
        assert_eq!(
            h.shell
                .selector_modal()
                .trading()
                .expect("trading")
                .mounted_modal(),
            Some(trading_modal_root),
            "trading selector 2k filter must preserve ModalShell root NodeId for `{q}`"
        );
    }

    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_unloaded_venue(VenueId::Okx);
    h.step_ms(16.0);
    assert_eq!(
        h.shell
            .selector_modal()
            .trading()
            .expect("trading")
            .mounted_modal(),
        Some(trading_modal_root),
        "trading selector switching to unloaded venue must preserve ModalShell root NodeId"
    );

    let rt_handle = h.rt.handle().clone();
    let dir = Arc::clone(&h.shell.services().venue_directory);
    rt_handle
        .block_on(dir.load(VenueId::Okx))
        .expect("load okx");
    h.step_ms(16.0);
    assert_eq!(
        h.shell
            .selector_modal()
            .trading()
            .expect("trading")
            .mounted_modal(),
        Some(trading_modal_root),
        "trading selector transitioning unloaded->loaded must preserve ModalShell root NodeId"
    );

    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    h.shell
        .selector_modal_mut()
        .trading_mut()
        .expect("trading")
        .select_scope(binance_spot);
    h.step_ms(16.0);
    assert_eq!(
        h.shell
            .selector_modal()
            .trading()
            .expect("trading")
            .mounted_modal(),
        Some(trading_modal_root)
    );
    drop(trading_handle);
    for _ in 0..8 {
        h.step_ms(16.0);
    }

    let pm_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    let hl_route = VenueRoute::new_static(VenueId::Hyperliquid, "outcome-core");
    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    let pm_events: Vec<PredictionEventCard> = (0..12)
        .map(|i| PredictionEventCard {
            event: PredictionEventRef {
                route: pm_route.clone(),
                event_id: format_smolstr!("pm-ev-{i}"),
            },
            title: format_smolstr!("PM Event {i}"),
            category: cat_macro.clone(),
            end_time: UnixMillis::new(1_785_500_000_000),
            volume: Some(parse_decimal("100000").expect("dec")),
            liquidity: Some(parse_decimal("50000").expect("dec")),
            options: vec![PredictionOptionSummary {
                label: SmolStr::new_static("Yes"),
                probability: Some(parse_decimal("0.55").expect("dec")),
            }],
        })
        .collect();
    h.market.set_catalog(
        vec![ScopeDescriptor {
            route: pm_route,
            has_catalog: true,
            capabilities: CapabilitySet::EMPTY.with(CapabilityId::PredictionEvents),
        }],
        Vec::new(),
    );
    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Hyperliquid, VenueLoadState::Unloaded);
    h.market.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events: pm_events,
            categories: vec![cat_macro],
            next_cursor: None,
        }),
    );
    h.market.state.write().prediction_pages.insert(
        VenueId::Hyperliquid,
        Ok(PredictionEventsPage {
            events: vec![PredictionEventCard {
                event: PredictionEventRef {
                    route: hl_route,
                    event_id: SmolStr::new_static("hl-ev-0"),
                },
                title: SmolStr::new_static("HL Event 0"),
                category: PredictionCategory {
                    key: SmolStr::new_static("crypto"),
                    label: SmolStr::new_static("Crypto"),
                },
                end_time: UnixMillis::new(1_785_500_000_000),
                volume: None,
                liquidity: None,
                options: vec![],
            }],
            categories: vec![],
            next_cursor: None,
        }),
    );

    let pred_handle = h.shell.open_instrument_picker(
        InstrumentPickerRequest {
            pane_id: PaneId::new_static("inv-pred"),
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
            .is_some_and(|p| p.cards().len() == 12)
    });
    h.step_ms(16.0);

    let pred_modal_root = h
        .shell
        .selector_modal()
        .prediction()
        .expect("pred")
        .mounted_modal()
        .expect("pred modal root");

    let services = h.shell.services().clone();
    h.shell
        .selector_modal_mut()
        .prediction_mut()
        .expect("pred")
        .select_venue(VenueId::Hyperliquid, &services);
    h.step_ms(16.0);
    assert_eq!(
        h.shell
            .selector_modal()
            .prediction()
            .expect("pred")
            .mounted_modal(),
        Some(pred_modal_root),
        "prediction selector switching to unloaded venue must preserve ModalShell root NodeId"
    );

    h.shell
        .selector_modal_mut()
        .prediction_mut()
        .expect("pred")
        .select_venue(VenueId::Polymarket, &services);
    h.wait_until(Duration::from_secs(2), |h| {
        h.shell
            .selector_modal()
            .prediction()
            .is_some_and(|p| p.cards().len() == 12)
    });
    h.step_ms(16.0);
    assert_eq!(
        h.shell
            .selector_modal()
            .prediction()
            .expect("pred")
            .mounted_modal(),
        Some(pred_modal_root),
        "prediction selector switching back to loaded venue must preserve ModalShell root NodeId"
    );
    drop(pred_handle);
}

#[test]
fn kytrix_autoconnect_failure_never_triggers_retry_storm() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let binance_spot = VenueRoute::new_static(VenueId::Binance, BINANCE_SPOT);
    let tabs = InstrumentTabsConfig::<DefaultTabConfig>::single(InstrumentSelection::new(
        ListingKey::new(binance_spot, "BTC/USDT"),
    ));
    let ws_id = WorkspaceId::new_static("ws-retry-storm");
    let doc = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("FailDesk"),
            layout: WorkspaceLayout::Pane {
                pane: PaneSpec {
                    id: PaneId::new_static("pane-fail-storm"),
                    content: PaneContentSpec::Widget {
                        widget_id: SmolStr::new_static("kytrix.candlestick"),
                        config: Some(VersionedWidgetConfig::encode(&tabs).expect("tabs")),
                    },
                    follow_group: None,
                },
            },
        }],
        widget_defaults: Default::default(),
    };

    let mut h = TestHarness::build_with_setup(false, None, fixed, Some(doc), |market| {
        market.set_venue_load_result(VenueId::Binance, Err(MarketError::Timeout));
    });
    h.wait_until(Duration::from_secs(2), |h| {
        matches!(
            h.shell
                .services()
                .venue_directory
                .venue_state(VenueId::Binance),
            VenueLoadState::Failed(_)
        )
    });

    for _ in 0..100 {
        h.step_ms(16.0);
    }

    let calls = h.market.take_load_calls();
    assert_eq!(
        calls,
        vec![VenueId::Binance],
        "auto-connect failure load call count must stay strictly == 1 across 100 consecutive ticks"
    );
}

#[test]
fn kytrix_titlebar_zero_venues_trigger_and_single_continuous_drag_spacer() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 720.0);

    let tb_root = h.shell.titlebar().root_node();
    let drag_nodes = h.shell.titlebar().drag_nodes();
    assert_eq!(
        drag_nodes.len(),
        1,
        "TitleBar must expose exactly 1 continuous center drag_spacer"
    );

    let win = h.headless.window(h.win_id).expect("win");
    let tb_content = win.children(tb_root)[0];
    let zones = win.children(tb_content);
    assert_eq!(zones.len(), 3);
    assert_eq!(zones[1], drag_nodes[0]);
    assert_eq!(win.children(zones[0]).len(), 1);
    assert_eq!(
        Some(win.children(zones[0])[0]),
        h.shell.titlebar().workspace_trigger_node()
    );

    let left_r = win.node_screen_rect(zones[0]);
    let drag_r = win.node_screen_rect(zones[1]);
    let right_r = win.node_screen_rect(zones[2]);
    assert!(drag_r.size.width.0 > 400.0);
    assert!((drag_r.origin.x.0 - (left_r.origin.x.0 + left_r.size.width.0)).abs() < 0.5);
    assert!((right_r.origin.x.0 - (drag_r.origin.x.0 + drag_r.size.width.0)).abs() < 0.5);

    for n in dom_nodes(win) {
        let in_tb = crate::harness::is_descendant(win, n.id, tb_root);
        if !in_tb {
            continue;
        }
        if let Some(label) = n.a11y_label.as_deref() {
            assert!(!label.contains("Market Venues"));
            assert!(!label.contains("市场数据源"));
        }
        if let Some(text) = n.text.as_deref() {
            assert!(!text.contains("0/5"));
            assert!(!text.contains("Market Venues"));
        }
    }
}

#[test]
fn kytrix_new_surfaces_zero_text_overlap_in_en_and_zh_cn() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 800.0);

    h.shell
        .services()
        .config
        .update(|cfg: &mut AppConfig| {
            cfg.network.proxies.insert(
                SmolStr::new_static("hk-edge"),
                NamedProxyConfig {
                    protocol: ProxyProtocol::Http,
                    host: SmolStr::new_static("127.0.0.1"),
                    port: 7890,
                    username: None,
                    has_password: false,
                    resolve_dns_at_remote: true,
                },
            );
            cfg.network.route_overrides.insert(
                SmolStr::new_static(ROUTE_BINANCE),
                ProxyRoute::Named {
                    name: SmolStr::new_static("hk-edge"),
                },
            );
            Ok(())
        })
        .expect("seed proxy");

    seed_2k_binance_listings(&h);
    let okx_swap = VenueRoute::new_static(VenueId::Okx, OKX_SWAP);
    let hl_perp = VenueRoute::new_static(VenueId::Hyperliquid, HYPERLIQUID_CORE_PERP);
    let pm_route = VenueRoute::new_static(VenueId::Polymarket, POLYMARKET_PREDICT);
    h.market.set_venue_load_fixture(
        VenueId::Okx,
        vec![ScopeDescriptor {
            route: okx_swap.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        }],
        vec![make_listing(
            okx_swap,
            "BTC-USDT-SWAP",
            "BTC",
            InstrumentKind::Perpetual,
        )],
    );
    h.market.set_venue_load_fixture(
        VenueId::Hyperliquid,
        vec![ScopeDescriptor {
            route: hl_perp.clone(),
            capabilities: perp_caps(),
            has_catalog: true,
        }],
        vec![make_listing(
            hl_perp,
            "BTC",
            "BTC",
            InstrumentKind::Perpetual,
        )],
    );
    let cat_macro = PredictionCategory {
        key: SmolStr::new_static("macro"),
        label: SmolStr::new_static("Macro"),
    };
    let pm_events: Vec<PredictionEventCard> = (0..12)
        .map(|i| PredictionEventCard {
            event: PredictionEventRef {
                route: pm_route.clone(),
                event_id: format_smolstr!("ev-{i}"),
            },
            title: format_smolstr!("Will event {i} happen before year end?"),
            category: cat_macro.clone(),
            end_time: UnixMillis::new(1_785_500_000_000),
            volume: Some(parse_decimal("500000").expect("dec")),
            liquidity: Some(parse_decimal("120000").expect("dec")),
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
        })
        .collect();
    h.market.state.write().prediction_pages.insert(
        VenueId::Polymarket,
        Ok(PredictionEventsPage {
            events: pm_events,
            categories: vec![cat_macro],
            next_cursor: None,
        }),
    );
    h.market
        .set_venue_state(VenueId::Polymarket, VenueLoadState::Loaded);
    h.market
        .state
        .write()
        .credentials_needed
        .insert(VenueId::Longbridge, true);
    let _ = h.market_ws_tx.send(Arc::from(vec![
        ws_metric(
            "binance:spot",
            "Binance",
            "spot",
            WsConnectionState::Connected,
            Some(21),
        ),
        ws_metric(
            "binance:usdm",
            "Binance",
            "usd-m",
            WsConnectionState::Connected,
            Some(64),
        ),
    ]));
    let _ = h.kytrix_ws_tx.send(Some(ws_metric(
        "kytrix:ws",
        "Kytrix",
        "cloud",
        WsConnectionState::Connected,
        Some(14),
    )));
    h.step_ms(16.0);

    for locale in [Locale::En, Locale::ZhCn] {
        h.shell
            .services()
            .config
            .update(|cfg: &mut AppConfig| {
                cfg.locale = locale;
                Ok(())
            })
            .expect("set locale");
        h.sync_config();
        h.step_ms(16.0);

        h.click_node(h.shell.statusbar().right_slot_node());
        for _ in 0..8 {
            h.step_ms(16.0);
        }
        assert!(h.shell.statusbar().connection_popover_open());
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
        assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
        for _ in 0..10 {
            h.step_ms(16.0);
        }

        let trading_handle = h.shell.open_instrument_picker(
            InstrumentPickerRequest {
                pane_id: PaneId::new_static("overlap-trading"),
                tab_id: None,
                capability: InstrumentCapabilitySpec {
                    required_capability: CapabilityId::Candlesticks,
                    kind_filter: InstrumentKindFilter::All,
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
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));

        h.shell
            .selector_modal_mut()
            .trading_mut()
            .expect("trading")
            .select_unloaded_venue(VenueId::Longbridge);
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));

        let modal_node = h
            .shell
            .selector_modal()
            .trading()
            .expect("trading")
            .mounted_modal()
            .expect("modal");
        let creds_btn = {
            let win = h.headless.window(h.win_id).expect("win");
            let label = h
                .shell
                .host()
                .language
                .translate()
                .text("shell.selector.configure_credentials");
            find_visible_button_by_text(win, modal_node, label.as_str()).expect("creds btn")
        };
        h.click_node(creds_btn);
        for _ in 0..6 {
            h.step_ms(16.0);
        }
        assert!(h.shell.credentials_modal().is_open());
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
        assert!(h.key_down(KeyCode::Escape, Modifiers::default()));
        for _ in 0..10 {
            h.step_ms(16.0);
        }
        drop(trading_handle);
        for _ in 0..6 {
            h.step_ms(16.0);
        }

        let pred_handle = h.shell.open_instrument_picker(
            InstrumentPickerRequest {
                pane_id: PaneId::new_static("overlap-pred"),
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
                .is_some_and(|p| p.cards().len() == 12)
        });
        for _ in 0..4 {
            h.step_ms(16.0);
        }
        assert_no_visible_text_overlap(h.headless.window(h.win_id).expect("win"));
        drop(pred_handle);
        for _ in 0..6 {
            h.step_ms(16.0);
        }
    }

    let _ = LogicalPoint::new(px(0.0), px(0.0));
}

fn idle_probe_metric_at(
    id: &'static str,
    label: &'static str,
    rtt_ms: Option<u32>,
    ts_ms: i64,
) -> WsConnectionMetrics {
    WsConnectionMetrics {
        id: SmolStr::new_static(id),
        label: SmolStr::new_static(label),
        short_label: SmolStr::new_static(label),
        scope: SmolStr::new_static("probe"),
        kind: WsMetricKind::IdleProbe,
        state: WsConnectionState::Connected,
        rtt_ms,
        updated_at: UnixMillis::new(ts_ms).expect("ts"),
    }
}

#[test]
fn kytrix_idle_probe_steady_and_identical_rtt_zero_churn_and_zero_dom_mutations() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 720.0);

    h.market
        .set_venue_state(VenueId::Binance, VenueLoadState::Loaded);
    h.market
        .set_venue_state(VenueId::Okx, VenueLoadState::Loaded);
    let _ = h.market_ws_tx.send(Arc::from(vec![
        idle_probe_metric_at("binance:probe", "Binance", Some(28), 1_784_125_800_000),
        idle_probe_metric_at("okx:probe", "OKX", Some(42), 1_784_125_800_000),
    ]));
    for _ in 0..12 {
        h.step_ms(16.0);
    }
    assert!(!h.shell.statusbar().connection_popover_open());
    assert!(h.shell.statusbar().right_slot_chip_nodes().is_empty());
    assert!(h.shell.statusbar().right_slot_divider_node().is_none());

    let theme = h.shell.host().current_theme(h.headless.reactive());
    let tr = h.shell.host().language.translate().clone();
    let sum_before = h.shell.statusbar().right_slot_summary_node();
    let closed_nodes = h.headless.window(h.win_id).expect("win").live_node_count();
    let closed_rebuilds = h.headless.batch_rebuilds(h.win_id);

    for step in 1i64..=5 {
        let ts = 1_784_125_800_000 + step * 10_000;
        let _ = h.market_ws_tx.send(Arc::from(vec![
            idle_probe_metric_at("binance:probe", "Binance", Some(28), ts),
            idle_probe_metric_at("okx:probe", "OKX", Some(42), ts),
        ]));
        let dirty = {
            let win = h.headless.window_mut(h.win_id).expect("win");
            h.shell.statusbar_mut().sync(win, &theme, &tr)
        };
        assert!(
            !dirty,
            "identical idle probe update step={step} must not mutate StatusBar"
        );
        let out = h.headless.step_window(h.win_id, 16.0).expect("step");
        assert!(!out.did_layout && !out.did_paint);
    }

    let mut closed_non_idle = 0u64;
    let mut closed_layout = 0u64;
    let mut closed_paint = 0u64;
    let mut closed_churn = 0u64;
    for _ in 0..24 {
        {
            let (win, reactive) = h
                .headless
                .window_and_reactive_mut(h.win_id)
                .expect("window");
            let _ = h.shell.tick_frame(win, reactive, 0.0166);
        }
        let out = h.headless.step_window(h.win_id, 16.6).expect("step");
        if !out.idle {
            closed_non_idle += 1;
        }
        if out.did_layout {
            closed_layout += 1;
        }
        if out.did_paint {
            closed_paint += 1;
        }
        let cur = h.headless.window(h.win_id).expect("win").live_node_count();
        closed_churn = closed_churn.max(cur.abs_diff(closed_nodes) as u64);
    }
    assert_eq!(closed_non_idle, 0);
    assert_eq!(closed_layout, 0);
    assert_eq!(closed_paint, 0);
    assert_eq!(closed_churn, 0);
    assert_eq!(h.headless.batch_rebuilds(h.win_id), closed_rebuilds);
    assert_eq!(h.shell.statusbar().right_slot_summary_node(), sum_before);

    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..20 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().connection_popover_open());
    let card_before = h.shell.statusbar().active_card_node().expect("open card");
    let open_nodes = h.headless.window(h.win_id).expect("win").live_node_count();
    let open_rebuilds = h.headless.batch_rebuilds(h.win_id);

    for step in 10i64..=14 {
        let ts = 1_784_125_800_000 + step * 10_000;
        let _ = h.market_ws_tx.send(Arc::from(vec![
            idle_probe_metric_at("binance:probe", "Binance", Some(28), ts),
            idle_probe_metric_at("okx:probe", "OKX", Some(42), ts),
        ]));
        let dirty = {
            let win = h.headless.window_mut(h.win_id).expect("win");
            h.shell.statusbar_mut().sync(win, &theme, &tr)
        };
        assert!(
            !dirty,
            "identical idle probe update with open ConnectionCenter step={step} must produce zero DOM mutations"
        );
        let out = h.headless.step_window(h.win_id, 16.0).expect("step");
        assert!(!out.did_layout && !out.did_paint);
    }

    let mut open_non_idle = 0u64;
    let mut open_layout = 0u64;
    let mut open_paint = 0u64;
    let mut open_churn = 0u64;
    for _ in 0..16 {
        {
            let (win, reactive) = h
                .headless
                .window_and_reactive_mut(h.win_id)
                .expect("window");
            let _ = h.shell.tick_frame(win, reactive, 0.0166);
        }
        let out = h.headless.step_window(h.win_id, 16.6).expect("step");
        if !out.idle {
            open_non_idle += 1;
        }
        if out.did_layout {
            open_layout += 1;
        }
        if out.did_paint {
            open_paint += 1;
        }
        let cur = h.headless.window(h.win_id).expect("win").live_node_count();
        open_churn = open_churn.max(cur.abs_diff(open_nodes) as u64);
    }
    assert_eq!(open_non_idle, 0);
    assert_eq!(open_layout, 0);
    assert_eq!(open_paint, 0);
    assert_eq!(open_churn, 0);
    assert_eq!(h.headless.batch_rebuilds(h.win_id), open_rebuilds);
    assert_eq!(h.shell.statusbar().active_card_node(), Some(card_before));
}

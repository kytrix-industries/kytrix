use std::{
    convert::Infallible,
    future::poll_fn,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use bitcode::Buffer as BitcodeBuffer;
use bytes::{BufMut, Bytes, BytesMut};
use config::{
    hub::ConfigHub,
    schema::{
        AppConfig, BinanceSpotHttpOrigin, BinanceSpotWsOrigin, LongbridgeRegion, NamedProxyConfig,
        OkxRegion, ProxyProtocol, ProxyRoute,
    },
    secret::{InMemorySecretStore, SecretKey, SecretStore},
};
use data_core::{
    decimal::parse_decimal,
    download::BoxFuture,
    stream::{DataStream, StreamCloseReason, StreamEvent, StreamState},
    time::UnixMillis,
    ws_metrics::{WsConnectionMetrics, WsConnectionState, WsMetricKind},
};
use futures::{SinkExt, StreamExt};
use http::{HeaderMap, Request, Response, StatusCode};
use hyper::{
    body::{Body, Frame as HyperFrame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use i18n::locale::Locale;
use jiff::Timestamp;
use kytrix::app::services::{ROUTE_BINANCE, ROUTE_OKX, build_proxy_table};
use kytrix_client::{
    auth::service::AuthClient,
    endpoints::{KytrixEndpoints, ROUTE_KEY_ACCOUNT, ROUTE_KEY_KYTRIX},
    wire::schema::{
        AccountIdentity as WireAccountIdentity, ClientFrame, ClientRequest,
        LinkedIdentity as WireLinkedIdentity, NewsEvent as WireNewsEvent, NewsItem as WireNewsItem,
        NewsKind as WireNewsKind, NewsSource as WireNewsSource, OAuthProvider as WireOAuthProvider,
        PlanCode as WirePlanCode, PlanFeatures as WirePlanFeatures, PushEvent, ResponsePayload,
        ServerFrame, SessionState as WireSessionState, XPostsBatch,
    },
    ws::client::KytrixClient,
};
use kytrix_model::{
    domains::NewsEvent,
    ports::{KytrixAuthService, KytrixDataSource},
    session::{OAuthProvider, PlanCode},
};
use longbridge_proto::{control::Command as ControlCommand, quote::Command as QuoteCommand};
use market_model::{
    error::{MarketError, VenueLoadState},
    instrument::{InstrumentKind, InstrumentSelection, ListingKey},
    market::{Adjustment, TimeFrame},
    ports::{MarketDataSource, VenueDirectory},
    prediction::{
        PredictionCategory, PredictionEventCard, PredictionEventRef, PredictionEventsPage,
        PredictionOptionSummary,
    },
    venue::{
        BINANCE_SPOT, BINANCE_USD_M_PERP, CapabilityId, CapabilitySet, HYPERLIQUID_CORE_PERP,
        LONGBRIDGE_US, OKX_SPOT, OKX_SWAP, POLYMARKET_PREDICT, ScopeDescriptor, VenueId,
        VenueRoute,
    },
};
use market_runtime::{
    adapter::{
        HyperliquidWalletAdapter, LoadedCatalog, MarketFeedAdapter, PerpStatsAdapter,
        PredictionAdapter, VenueAdapter, VenueContext, VenueProbeTarget,
    },
    hub::MarketHub,
    ws_pool::{ReconnectPolicy, WsConnKey},
};
use parking_lot::Mutex;
use smol_str::{SmolStr, format_smolstr};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    runtime::Handle,
    sync::{broadcast, watch},
};
use tokio_util::sync::CancellationToken;
use transport::{
    error::TransportError,
    http::{HttpProfile, HttpRequest},
    hub::{TransportHub, TransportPolicy},
    proxy::router::{ProxyEndpoint, ResolvedProxy, RouteKey, SystemProxyProvider},
    ws::WsMessage,
};
use ui::{
    event::{KeyCode, Modifiers},
    math::{LogicalPoint, px},
};
use url::Url;
use venue_longbridge::{
    adapter::LongbridgeAdapter,
    credentials::{access_token_secret_key, app_key_secret_key, app_secret_secret_key},
    endpoints::LongbridgeEndpoints,
    protocol::{DecodedFrame, PACKET_TYPE_PUSH, PACKET_TYPE_RESPONSE, decode_frame},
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
use yawc::frame::{Frame, OpCode};
use zeroize::Zeroizing;

use crate::harness::{
    TestHarness, find_node_by_a11y_label, find_visible_button_by_text, make_listing, perp_caps,
    spot_caps,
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

    for (state, rtt) in [
        (Some((WsConnectionState::Connected, Some(18))), 18i32),
        (Some((WsConnectionState::Connected, Some(85))), 85),
        (Some((WsConnectionState::Connected, Some(180))), 180),
        (Some((WsConnectionState::Connecting, None)), -1),
        (Some((WsConnectionState::Reconnecting, None)), -2),
        (Some((WsConnectionState::Reconnecting, Some(999))), 999),
        (None, -3),
        (Some((WsConnectionState::Connected, Some(12))), 12),
    ] {
        let next = state.map(|(st, rtt_ms)| ws_metric("kytrix:ws", "Kytrix", "Intel", st, rtt_ms));
        let _ = h.kytrix_ws_tx.send(next);
        let dirty = {
            let win = h.headless.window_mut(h.win_id).expect("win");
            h.shell.statusbar_mut().sync(win, &theme, &tr)
        };
        assert!(
            !dirty,
            "kytrix_cloud_closed_popover_zero_statusbar_dom_mutations: rtt={rtt}"
        );
        let out = h.headless.step_window(h.win_id, 16.0).expect("step");
        assert!(!out.did_layout && !out.did_paint);
    }

    for (idx, probe_rtt) in [Some(15), Some(75), Some(160), None, Some(28)]
        .into_iter()
        .enumerate()
    {
        let ts = 1_784_125_800_000 + ((idx as i64) + 1) * 1_000;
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
            idle_probe_metric_at("hyperliquid:probe", "Hyperliquid", probe_rtt, ts),
        ]));
        let dirty = {
            let win = h.headless.window_mut(h.win_id).expect("win");
            h.shell.statusbar_mut().sync(win, &theme, &tr)
        };
        assert!(
            !dirty,
            "idle_probe_closed_popover_zero_statusbar_dom_mutations: probe_rtt={probe_rtt:?}"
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
            idle_probe_metric_at(
                "hyperliquid:probe",
                "Hyperliquid",
                Some(28),
                1_784_125_810_000,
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

fn collect_subtree_ids(win: &ui::app::Window, root: ui::tree::NodeId) -> Vec<ui::tree::NodeId> {
    let mut stack = vec![root];
    let mut out = Vec::new();
    while let Some(node) = stack.pop() {
        out.push(node);
        stack.extend(win.children(node));
    }
    out
}

#[test]
fn kytrix_connection_center_open_rtt_burst_zero_node_churn_and_tooltip_preserved() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

    for venue in VenueId::ALL {
        h.market.set_venue_state(venue, VenueLoadState::Loaded);
    }

    let make_burst = |step: u32, ts_ms: i64| -> (Arc<[WsConnectionMetrics]>, WsConnectionMetrics) {
        let base_rtt = match step % 3 {
            0 => 18 + (step % 7) * 3,
            1 => 72 + (step % 5) * 9,
            _ => 152 + (step % 6) * 11,
        };
        let m = |id: &'static str, label: &'static str, scope: &'static str, delta: u32| {
            WsConnectionMetrics {
                id: SmolStr::new_static(id),
                label: SmolStr::new_static(label),
                short_label: SmolStr::new_static(label),
                scope: SmolStr::new_static(scope),
                kind: WsMetricKind::ActiveStream,
                state: WsConnectionState::Connected,
                rtt_ms: Some(base_rtt + delta),
                updated_at: UnixMillis::new(ts_ms).expect("ts"),
            }
        };
        let market: Arc<[WsConnectionMetrics]> = Arc::from(vec![
            m("binance:spot", "Binance", "spot", 1),
            m("binance:usdm", "Binance", "usd-m", 4),
            m("okx:spot", "OKX", "spot", 2),
            m("okx:swap", "OKX", "swap", 5),
            m("hyperliquid:perp", "Hyperliquid", "perp", 3),
            m("longbridge:us", "Longbridge", "us", 6),
            m("longbridge:hk", "Longbridge", "hk", 8),
            m("polymarket:predict", "Polymarket", "predict", 7),
        ]);
        let kytrix = WsConnectionMetrics {
            id: SmolStr::new_static("kytrix:ws"),
            label: SmolStr::new_static("Kytrix"),
            short_label: SmolStr::new_static("Kytrix"),
            scope: SmolStr::new_static("Intel"),
            kind: WsMetricKind::ActiveStream,
            state: WsConnectionState::Connected,
            rtt_ms: Some(base_rtt + 2),
            updated_at: UnixMillis::new(ts_ms).expect("ts"),
        };
        (market, kytrix)
    };

    let (init_market, init_kx) = make_burst(0, 1_784_125_800_000);
    let _ = h.market_ws_tx.send(init_market);
    let _ = h.kytrix_ws_tx.send(Some(init_kx));
    for _ in 0..8 {
        h.step_ms(16.0);
    }

    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..16 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().connection_popover_open());

    let panel_before = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("open popover panel");
    let refresh_btn = {
        let win = h.headless.window(h.win_id).expect("win");
        find_node_by_a11y_label(win, panel_before, "Refresh Catalog").expect("refresh button")
    };
    let refresh_center = h.node_center(refresh_btn);
    h.move_pointer(refresh_center);
    for _ in 0..32 {
        h.step_ms(16.0);
    }

    let tip_before = h
        .headless
        .window(h.win_id)
        .expect("win")
        .active_tooltip()
        .expect("tooltip active on hovered IconButton");
    assert_eq!(tip_before.0, refresh_btn);

    let live_nodes_before = h.headless.window(h.win_id).expect("win").live_node_count();
    let viewport_before = h
        .shell
        .statusbar()
        .connection_center_scroll_viewport()
        .expect("scroll viewport");
    let venue_cards_before = h
        .shell
        .statusbar()
        .connection_center_venue_card_nodes()
        .expect("venue cards");
    let kytrix_card_before = h
        .shell
        .statusbar()
        .connection_center_kytrix_card_node()
        .expect("kytrix card");

    let theme = h.shell.host().current_theme(h.headless.reactive());
    let tr = h.shell.host().language.translate().clone();

    for step in 1u32..=20 {
        let ts = 1_784_125_800_000 + (step as i64) * 500;
        let (market, kx) = make_burst(step, ts);
        let _ = h.market_ws_tx.send(market);
        let _ = h.kytrix_ws_tx.send(Some(kx));
        {
            let win = h.headless.window_mut(h.win_id).expect("win");
            let _ = h.shell.statusbar_mut().sync(win, &theme, &tr);
        }
        let _ = h.headless.step_window(h.win_id, 16.0).expect("step");

        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(
            win.live_node_count(),
            live_nodes_before,
            "open RTT burst step={step} must produce zero node churn"
        );
        assert_eq!(h.shell.statusbar().active_card_node(), Some(panel_before));
        assert_eq!(
            h.shell.statusbar().connection_center_scroll_viewport(),
            Some(viewport_before)
        );
        assert_eq!(
            h.shell.statusbar().connection_center_venue_card_nodes(),
            Some(venue_cards_before)
        );
        assert_eq!(
            h.shell.statusbar().connection_center_kytrix_card_node(),
            Some(kytrix_card_before)
        );
        assert!(win.is_alive(refresh_btn));
        assert_eq!(
            win.active_tooltip(),
            Some(tip_before),
            "open RTT burst step={step} must keep active tooltip alive without flicker"
        );
    }

    let (same_market, same_kx) = make_burst(20, 1_784_125_900_000);
    let _ = h.market_ws_tx.send(same_market);
    let _ = h.kytrix_ws_tx.send(Some(same_kx));
    let dirty = {
        let win = h.headless.window_mut(h.win_id).expect("win");
        h.shell.statusbar_mut().sync(win, &theme, &tr)
    };
    assert!(
        !dirty,
        "identical RTT tick while ConnectionCenter open must return dirty == false"
    );
    let out = h.headless.step_window(h.win_id, 16.0).expect("step");
    assert!(!out.did_layout && !out.did_paint);
}

#[test]
fn kytrix_connection_center_venue_state_transition_isolated_mutation() {
    let fixed: Timestamp = "2026-07-15T14:30:00Z".parse().expect("ts");
    let mut h = TestHarness::build(false, None, fixed);
    h.resize(1280.0, 900.0);

    h.click_node(h.shell.statusbar().right_slot_node());
    for _ in 0..16 {
        h.step_ms(16.0);
    }
    assert!(h.shell.statusbar().connection_popover_open());

    let panel_before = h
        .shell
        .statusbar()
        .active_card_node()
        .expect("open popover panel");
    let viewport_before = h
        .shell
        .statusbar()
        .connection_center_scroll_viewport()
        .expect("scroll viewport");
    let venue_cards_before = h
        .shell
        .statusbar()
        .connection_center_venue_card_nodes()
        .expect("venue cards");
    let kytrix_card_before = h
        .shell
        .statusbar()
        .connection_center_kytrix_card_node()
        .expect("kytrix card");

    let (other_card_subtrees, kytrix_subtree) = {
        let win = h.headless.window(h.win_id).expect("win");
        let others: Vec<Vec<ui::tree::NodeId>> = venue_cards_before
            .iter()
            .enumerate()
            .filter(|(idx, _)| *idx != VenueId::Binance as usize)
            .map(|(_, &card)| collect_subtree_ids(win, card))
            .collect();
        let kx = collect_subtree_ids(win, kytrix_card_before);
        (others, kx)
    };

    for next_state in [
        VenueLoadState::Loading,
        VenueLoadState::Failed(MarketError::Timeout),
        VenueLoadState::Loading,
        VenueLoadState::Loaded,
        VenueLoadState::Unloaded,
    ] {
        h.market.set_venue_state(VenueId::Binance, next_state);
        for _ in 0..4 {
            h.step_ms(16.0);
        }

        let win = h.headless.window(h.win_id).expect("win");
        assert_eq!(h.shell.statusbar().active_card_node(), Some(panel_before));
        assert_eq!(
            h.shell.statusbar().connection_center_scroll_viewport(),
            Some(viewport_before)
        );
        assert_eq!(
            h.shell.statusbar().connection_center_venue_card_nodes(),
            Some(venue_cards_before)
        );
        assert_eq!(
            h.shell.statusbar().connection_center_kytrix_card_node(),
            Some(kytrix_card_before)
        );

        let mut other_idx = 0usize;
        for (idx, &card) in venue_cards_before.iter().enumerate() {
            if idx == VenueId::Binance as usize {
                continue;
            }
            assert_eq!(
                collect_subtree_ids(win, card),
                other_card_subtrees[other_idx],
                "sibling venue card idx={idx} must not mutate during Binance state transition"
            );
            other_idx += 1;
        }
        assert_eq!(
            collect_subtree_ids(win, kytrix_card_before),
            kytrix_subtree,
            "Kytrix Cloud card must not mutate during Binance state transition"
        );
    }
}

struct CountingSystemProxy {
    resolve_calls: AtomicUsize,
    fingerprint: AtomicU64,
    proxy: Mutex<ResolvedProxy>,
}

impl CountingSystemProxy {
    fn new(fingerprint: u64, proxy: ResolvedProxy) -> Self {
        Self {
            resolve_calls: AtomicUsize::new(0),
            fingerprint: AtomicU64::new(fingerprint),
            proxy: Mutex::new(proxy),
        }
    }

    fn resolve_calls(&self) -> usize {
        self.resolve_calls.load(Ordering::SeqCst)
    }
}

impl SystemProxyProvider for CountingSystemProxy {
    fn resolve(&self, _target: &Url) -> Result<ResolvedProxy, TransportError> {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.proxy.lock().clone())
    }

    fn fingerprint(&self) -> u64 {
        self.fingerprint.load(Ordering::Acquire)
    }
}

struct BytesBody {
    data: Option<Bytes>,
}

impl BytesBody {
    fn new(bytes: Bytes) -> Self {
        let data = if bytes.is_empty() { None } else { Some(bytes) };
        Self { data }
    }

    fn empty() -> Self {
        Self { data: None }
    }
}

impl Body for BytesBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<HyperFrame<Self::Data>, Self::Error>>> {
        match self.data.take() {
            Some(bytes) => Poll::Ready(Some(Ok(HyperFrame::data(bytes)))),
            None => Poll::Ready(None),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        let len = self.data.as_ref().map_or(0, Bytes::len) as u64;
        SizeHint::with_exact(len)
    }
}

async fn collect_incoming_body(mut incoming: Incoming) -> Bytes {
    let mut buf = BytesMut::new();
    while let Some(Ok(frame)) = poll_fn(|cx| Pin::new(&mut incoming).poll_frame(cx)).await {
        if let Ok(data) = frame.into_data() {
            buf.extend_from_slice(&data);
        }
    }
    buf.freeze()
}

async fn spawn_loopback_http_proxy(rt: Handle) -> (SocketAddr, Arc<AtomicU32>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let addr = listener.local_addr().expect("proxy addr");
    let connects = Arc::new(AtomicU32::new(0));
    let cancel = CancellationToken::new();
    let task_connects = Arc::clone(&connects);
    let task_cancel = cancel.clone();
    let task_rt = rt.clone();
    rt.spawn(async move {
        loop {
            let mut client = tokio::select! {
                biased;
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let cnt = Arc::clone(&task_connects);
            task_rt.spawn(async move {
                let mut buf = Vec::with_capacity(512);
                let mut b = [0u8; 1];
                while client.read(&mut b).await.ok().is_some_and(|n| n == 1) {
                    buf.push(b[0]);
                    if buf.ends_with(b"\r\n\r\n") || buf.len() > 8192 {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let Some((first_line, rest_headers)) = head.split_once("\r\n") else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                if let Some(target) = first_line
                    .strip_prefix("CONNECT ")
                    .and_then(|r| r.split_ascii_whitespace().next())
                {
                    let Ok(mut upstream) = TcpStream::connect(target).await else {
                        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                        return;
                    };
                    cnt.fetch_add(1, Ordering::AcqRel);
                    if client
                        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let _ = client.flush().await;
                    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                    return;
                }
                let mut parts = first_line.split_ascii_whitespace();
                let (Some(method), Some(uri), Some(version)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                let Some(after_scheme) = uri.strip_prefix("http://") else {
                    let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                    return;
                };
                let (authority, path) = match after_scheme.split_once('/') {
                    Some((auth, p)) => (auth, format!("/{p}")),
                    None => (after_scheme, "/".to_owned()),
                };
                let Ok(mut upstream) = TcpStream::connect(authority).await else {
                    let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                    return;
                };
                cnt.fetch_add(1, Ordering::AcqRel);
                let forwarded = format!("{method} {path} {version}\r\n{rest_headers}");
                if upstream.write_all(forwarded.as_bytes()).await.is_err() {
                    return;
                }
                let _ = upstream.flush().await;
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    (addr, connects, cancel)
}

async fn spawn_loopback_probe_http_server(
    rt: Handle,
) -> (SocketAddr, Arc<AtomicU32>, CancellationToken) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind probe");
    let addr = listener.local_addr().expect("probe addr");
    let hits = Arc::new(AtomicU32::new(0));
    let cancel = CancellationToken::new();
    let task_hits = Arc::clone(&hits);
    let task_cancel = cancel.clone();
    let task_rt = rt.clone();
    rt.spawn(async move {
        loop {
            let stream = tokio::select! {
                biased;
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let hits = Arc::clone(&task_hits);
            task_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |_req: Request<Incoming>| {
                            let hits = Arc::clone(&hits);
                            async move {
                                hits.fetch_add(1, Ordering::SeqCst);
                                Ok::<_, Infallible>(
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .body(BytesBody::new(Bytes::from_static(b"ok")))
                                        .expect("probe resp"),
                                )
                            }
                        }),
                    )
                    .await;
            });
        }
    });
    (addr, hits, cancel)
}

async fn spawn_loopback_ws_echo_server(
    rt: Handle,
    cancel: CancellationToken,
) -> (SocketAddr, Arc<AtomicU32>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ws");
    let addr = listener.local_addr().expect("ws addr");
    let conns = Arc::new(AtomicU32::new(0));
    let task_conns = Arc::clone(&conns);
    let task_rt = rt.clone();
    rt.spawn(async move {
        loop {
            let stream = tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((s, _)) => s,
                    Err(_) => break,
                }
            };
            let conns = Arc::clone(&task_conns);
            let inner_rt = task_rt.clone();
            let inner_cancel = cancel.clone();
            task_rt.spawn(async move {
                let io = TokioIo::new(stream);
                let _ = http1::Builder::new()
                    .serve_connection(
                        io,
                        service_fn(move |mut req: Request<Incoming>| {
                            let conns = Arc::clone(&conns);
                            let inner_rt = inner_rt.clone();
                            let inner_cancel = inner_cancel.clone();
                            async move {
                                let Ok((resp, fut)) = yawc::WebSocket::upgrade(&mut req) else {
                                    return Ok::<_, hyper::Error>(
                                        Response::builder()
                                            .status(StatusCode::OK)
                                            .body(BytesBody::empty())
                                            .expect("ws probe ok"),
                                    );
                                };
                                conns.fetch_add(1, Ordering::SeqCst);
                                inner_rt.spawn(async move {
                                    let Ok(mut ws) = fut.await else {
                                        return;
                                    };
                                    loop {
                                        tokio::select! {
                                            biased;
                                            _ = inner_cancel.cancelled() => break,
                                            next = ws.next() => {
                                                let Some(frame) = next else {
                                                    break;
                                                };
                                                match frame.opcode() {
                                                    OpCode::Text => {
                                                        let _ = ws.send(Frame::text(frame.into_payload())).await;
                                                    }
                                                    OpCode::Binary => {
                                                        let _ = ws.send(Frame::binary(frame.into_payload())).await;
                                                    }
                                                    OpCode::Close => break,
                                                    _ => {}
                                                }
                                            }
                                        }
                                    }
                                });
                                Ok::<_, hyper::Error>(resp.map(|_| BytesBody::empty()))
                            }
                        }),
                    )
                    .with_upgrades()
                    .await;
            });
        }
    });
    (addr, conns)
}

struct LoopbackKytrixServer {
    http_addr: SocketAddr,
    ws_addr: SocketAddr,
    ws_connections: Arc<AtomicUsize>,
    push_tx: broadcast::Sender<ServerFrame>,
    shutdown: CancellationToken,
}

impl LoopbackKytrixServer {
    async fn start(rt: Handle) -> Self {
        let http_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind khttp");
        let http_addr = http_listener.local_addr().expect("khttp addr");
        let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind kws");
        let ws_addr = ws_listener.local_addr().expect("kws addr");
        let ws_connections = Arc::new(AtomicUsize::new(0));
        let (push_tx, _) = broadcast::channel::<ServerFrame>(64);
        let token_seq = Arc::new(AtomicU64::new(1));
        let shutdown = CancellationToken::new();

        {
            let shutdown = shutdown.clone();
            let token_seq = Arc::clone(&token_seq);
            let task_rt = rt.clone();
            rt.spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => break,
                        accepted = http_listener.accept() => {
                            let Ok((stream, _)) = accepted else {
                                break;
                            };
                            let token_seq = Arc::clone(&token_seq);
                            task_rt.spawn(async move {
                                let io = TokioIo::new(stream);
                                let _ = http1::Builder::new()
                                    .serve_connection(
                                        io,
                                        service_fn(move |req: Request<Incoming>| {
                                            let token_seq = Arc::clone(&token_seq);
                                            async move {
                                                let path = req.uri().path().to_owned();
                                                let _body = collect_incoming_body(req.into_body()).await;
                                                let resp = match path.as_str() {
                                                    "/oauth/token" => {
                                                        let seq = token_seq.fetch_add(1, Ordering::Relaxed);
                                                        let payload = serde_json::json!({
                                                            "access_token": format!("acc_{seq}"),
                                                            "token_type": "DPoP",
                                                            "expires_in": 600u64,
                                                            "refresh_token": format!("ref_{seq}"),
                                                            "scope": "realtime",
                                                            "kytrix_user_id": "11111111-2222-3333-4444-555555555555",
                                                            "kytrix_display_name": "Loopback User",
                                                            "kytrix_plan_code": PlanCode::Pro,
                                                            "kytrix_identities": [
                                                                {
                                                                    "provider": OAuthProvider::Google,
                                                                    "display_handle": "loopback@example.com",
                                                                }
                                                            ],
                                                        });
                                                        let json = serde_json::to_vec(&payload).expect("token json");
                                                        Response::builder()
                                                            .status(StatusCode::OK)
                                                            .header(http::header::CONTENT_TYPE, "application/json")
                                                            .body(BytesBody::new(Bytes::from(json)))
                                                            .expect("token resp")
                                                    }
                                                    "/oauth/revoke" => Response::builder()
                                                        .status(StatusCode::OK)
                                                        .body(BytesBody::empty())
                                                        .expect("revoke resp"),
                                                    _ => Response::builder()
                                                        .status(StatusCode::NOT_FOUND)
                                                        .body(BytesBody::empty())
                                                        .expect("404"),
                                                };
                                                Ok::<_, Infallible>(resp)
                                            }
                                        }),
                                    )
                                    .await;
                            });
                        }
                    }
                }
            });
        }

        {
            let shutdown = shutdown.clone();
            let ws_connections = Arc::clone(&ws_connections);
            let push_tx = push_tx.clone();
            let task_rt = rt.clone();
            rt.spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => break,
                        accepted = ws_listener.accept() => {
                            let Ok((stream, _)) = accepted else {
                                break;
                            };
                            let ws_connections = Arc::clone(&ws_connections);
                            let push_tx = push_tx.clone();
                            let shutdown = shutdown.clone();
                            let inner_rt = task_rt.clone();
                            task_rt.spawn(async move {
                                let io = TokioIo::new(stream);
                                let _ = http1::Builder::new()
                                    .serve_connection(
                                        io,
                                        service_fn(move |mut req: Request<Incoming>| {
                                            let ws_connections = Arc::clone(&ws_connections);
                                            let push_tx = push_tx.clone();
                                            let shutdown = shutdown.clone();
                                            let inner_rt = inner_rt.clone();
                                            async move {
                                                let has_v1 = req
                                                    .headers()
                                                    .get("sec-websocket-protocol")
                                                    .and_then(|v| v.to_str().ok())
                                                    .is_some_and(|v| v.split(',').any(|p| p.trim() == "kytrix.v1"));
                                                let Ok((mut resp, fut)) = yawc::WebSocket::upgrade(&mut req) else {
                                                    return Ok::<_, hyper::Error>(
                                                        Response::builder()
                                                            .status(StatusCode::OK)
                                                            .body(BytesBody::empty())
                                                            .expect("kytrix ws probe ok"),
                                                    );
                                                };
                                                if has_v1 {
                                                    resp.headers_mut().insert(
                                                        "sec-websocket-protocol",
                                                        http::HeaderValue::from_static("kytrix.v1"),
                                                    );
                                                }
                                                ws_connections.fetch_add(1, Ordering::AcqRel);
                                                let mut push_rx = push_tx.subscribe();
                                                inner_rt.spawn(async move {
                                                    let Ok(ws) = fut.await else {
                                                        return;
                                                    };
                                                    let mut stream = ws.into_streaming();
                                                    let mut enc_buf = BitcodeBuffer::new();
                                                    let mut dec_buf = BitcodeBuffer::new();
                                                    let initial_session = ServerFrame::SessionState(WireSessionState {
                                                        identity: WireAccountIdentity {
                                                            user_id: "11111111-2222-3333-4444-555555555555".to_owned(),
                                                            display_name: "Loopback User".to_owned(),
                                                            plan: WirePlanCode::Pro,
                                                            identities: vec![WireLinkedIdentity {
                                                                provider: WireOAuthProvider::Google,
                                                                display_handle: Some("loopback@example.com".to_owned()),
                                                            }],
                                                        },
                                                        features: WirePlanFeatures {
                                                            news: true,
                                                            crypto_etf: true,
                                                            economic_calendar: true,
                                                            fear_and_greed: true,
                                                            pentagon_pizza_index: true,
                                                            shipping_chokepoints: true,
                                                            market_indices: 50,
                                                            ethereum_wallet: 50,
                                                            solana_wallet: 50,
                                                            x_feed: 50,
                                                        },
                                                        next_change_at_ms: None,
                                                        revision: 1,
                                                    });
                                                    let init_bytes = enc_buf.encode(&initial_session).to_vec();
                                                    if stream.send(Frame::binary(init_bytes)).await.is_err() {
                                                        return;
                                                    }
                                                    loop {
                                                        tokio::select! {
                                                            biased;
                                                            _ = shutdown.cancelled() => break,
                                                            pushed = push_rx.recv() => {
                                                                match pushed {
                                                                    Ok(frame) => {
                                                                        let bytes = enc_buf.encode(&frame).to_vec();
                                                                        if stream.send(Frame::binary(bytes)).await.is_err() {
                                                                            break;
                                                                        }
                                                                    }
                                                                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                                                                    Err(broadcast::error::RecvError::Closed) => break,
                                                                }
                                                            }
                                                            next = stream.next() => {
                                                                let Some(frame) = next else {
                                                                    break;
                                                                };
                                                                match frame.opcode() {
                                                                    OpCode::Close => break,
                                                                    OpCode::Binary => {
                                                                        let Ok(req) = dec_buf.decode::<ClientFrame>(frame.into_payload().as_ref()) else {
                                                                            break;
                                                                        };
                                                                        let payload = match req.request {
                                                                            ClientRequest::SetSubscriptions { topics } => {
                                                                                ResponsePayload::SubscriptionsAck {
                                                                                    accepted: topics,
                                                                                    rejected: Vec::new(),
                                                                                }
                                                                            }
                                                                            ClientRequest::SearchXUsers { .. } => {
                                                                                ResponsePayload::XUsers(Vec::new())
                                                                            }
                                                                            ClientRequest::GetXPosts { .. } => {
                                                                                ResponsePayload::XPosts(XPostsBatch {
                                                                                    posts: Vec::new(),
                                                                                    profiles: Vec::new(),
                                                                                })
                                                                            }
                                                                            ClientRequest::ListXSelections
                                                                            | ClientRequest::AddXSelection { .. }
                                                                            | ClientRequest::RemoveXSelection { .. } => {
                                                                                ResponsePayload::XSelections(Vec::new())
                                                                            }
                                                                            ClientRequest::ListWalletSelections { .. }
                                                                            | ClientRequest::AddWalletSelection { .. }
                                                                            | ClientRequest::RemoveWalletSelection { .. } => {
                                                                                ResponsePayload::WalletSelections(Vec::new())
                                                                            }
                                                                            ClientRequest::Reauthenticate { .. } => {
                                                                                ResponsePayload::Ack
                                                                            }
                                                                        };
                                                                        let msg = ServerFrame::Response {
                                                                            id: req.id,
                                                                            result: Ok(payload),
                                                                        };
                                                                        let bytes = enc_buf.encode(&msg).to_vec();
                                                                        if stream.send(Frame::binary(bytes)).await.is_err() {
                                                                            break;
                                                                        }
                                                                    }
                                                                    _ => {}
                                                                }
                                                            }
                                                        }
                                                    }
                                                });
                                                Ok::<_, hyper::Error>(resp.map(|_| BytesBody::empty()))
                                            }
                                        }),
                                    )
                                    .with_upgrades()
                                    .await;
                            });
                        }
                    }
                }
            });
        }

        Self {
            http_addr,
            ws_addr,
            ws_connections,
            push_tx,
            shutdown,
        }
    }

    fn endpoints(&self) -> KytrixEndpoints {
        KytrixEndpoints {
            account_origin: Url::parse(&format!("http://{}", self.http_addr)).expect("url"),
            api_origin: Url::parse(&format!("http://{}/", self.http_addr)).expect("url"),
            ws_url: Url::parse(&format!("ws://{}/ws", self.ws_addr)).expect("url"),
        }
    }

    fn ws_connection_count(&self) -> usize {
        self.ws_connections.load(Ordering::Acquire)
    }

    fn push_news(&self, content: &str) {
        let _ = self
            .push_tx
            .send(ServerFrame::Push(PushEvent::News(WireNewsEvent::Item(
                WireNewsItem {
                    id: format!("news-{content}"),
                    kind: WireNewsKind::Crypto,
                    source: WireNewsSource::Telegram,
                    channel: Some("loopback".to_owned()),
                    title: None,
                    content: content.to_owned(),
                    url: None,
                    published_at_ms: 1_700_000_000_000,
                },
            ))));
    }

    fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

fn encode_lb_response(cmd: u8, req_id: u32, status: u8, body: &[u8]) -> Bytes {
    let len = body.len();
    let mut buf = BytesMut::with_capacity(10 + len);
    buf.put_u8(PACKET_TYPE_RESPONSE);
    buf.put_u8(cmd);
    buf.put_u32(req_id);
    buf.put_u8(status);
    buf.put_u8(((len >> 16) & 0xFF) as u8);
    buf.put_u8(((len >> 8) & 0xFF) as u8);
    buf.put_u8((len & 0xFF) as u8);
    buf.extend_from_slice(body);
    buf.freeze()
}

fn encode_lb_push(cmd: u8, body: &[u8]) -> Bytes {
    let len = body.len();
    let mut buf = BytesMut::with_capacity(5 + len);
    buf.put_u8(PACKET_TYPE_PUSH);
    buf.put_u8(cmd);
    buf.put_u8(((len >> 16) & 0xFF) as u8);
    buf.put_u8(((len >> 8) & 0xFF) as u8);
    buf.put_u8((len & 0xFF) as u8);
    buf.extend_from_slice(body);
    buf.freeze()
}

fn pb_varint(buf: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        buf.push(((v as u8) & 0x7f) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

fn pb_varint_field(buf: &mut Vec<u8>, field: u32, v: u64) {
    if v != 0 {
        pb_varint(buf, u64::from(field << 3));
        pb_varint(buf, v);
    }
}

fn pb_bytes_field(buf: &mut Vec<u8>, field: u32, data: &[u8]) {
    if !data.is_empty() {
        pb_varint(buf, u64::from((field << 3) | 2));
        pb_varint(buf, data.len() as u64);
        buf.extend_from_slice(data);
    }
}

fn pb_read_varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut out = 0u64;
    let mut shift = 0u32;
    while let Some((&b, rest)) = bytes.split_first() {
        *bytes = rest;
        out |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(out);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

fn pb_decode_repeated_strings(mut bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let Some(tag) = pb_read_varint(&mut bytes) else {
            break;
        };
        match tag & 0x07 {
            0 => {
                if pb_read_varint(&mut bytes).is_none() {
                    break;
                }
            }
            2 => {
                let Some(len) = pb_read_varint(&mut bytes) else {
                    break;
                };
                let len = len as usize;
                if bytes.len() < len {
                    break;
                }
                let (chunk, rest) = bytes.split_at(len);
                bytes = rest;
                if (tag >> 3) == 1
                    && let Ok(s) = std::str::from_utf8(chunk)
                {
                    out.push(s.to_owned());
                }
            }
            1 => {
                if bytes.len() < 8 {
                    break;
                }
                bytes = &bytes[8..];
            }
            5 => {
                if bytes.len() < 4 {
                    break;
                }
                bytes = &bytes[4..];
            }
            _ => break,
        }
    }
    out
}

fn encode_lb_auth_response() -> Vec<u8> {
    let mut out = Vec::new();
    pb_bytes_field(&mut out, 1, b"sess-lb");
    pb_varint_field(&mut out, 2, 2_000_000_000);
    pb_varint_field(&mut out, 3, 2);
    pb_varint_field(&mut out, 4, 1);
    out
}

fn encode_lb_quote_profile() -> Vec<u8> {
    let mut pkg = Vec::new();
    pb_bytes_field(&mut pkg, 1, b"US_BASIC");
    pb_bytes_field(&mut pkg, 2, b"US Basic");
    pb_bytes_field(&mut pkg, 4, b"US real-time");
    pb_varint_field(&mut pkg, 5, 1_700_000_000);

    let mut mkt_detail = Vec::new();
    pb_bytes_field(&mut mkt_detail, 1, &pkg);

    let mut map_entry = Vec::new();
    pb_bytes_field(&mut map_entry, 1, b"US");
    pb_bytes_field(&mut map_entry, 2, &mkt_detail);

    let mut level_detail = Vec::new();
    pb_bytes_field(&mut level_detail, 2, &map_entry);

    let mut resp = Vec::new();
    pb_varint_field(&mut resp, 1, 42);
    pb_bytes_field(&mut resp, 2, b"US_LV1");
    pb_varint_field(&mut resp, 3, 50);
    pb_varint_field(&mut resp, 4, 500);
    pb_bytes_field(&mut resp, 6, &level_detail);
    resp
}

fn encode_lb_security_quote_response(symbols: &[String]) -> Vec<u8> {
    let mut resp = Vec::new();
    for symbol in symbols {
        let mut q = Vec::new();
        pb_bytes_field(&mut q, 1, symbol.as_bytes());
        pb_bytes_field(&mut q, 2, b"150.00");
        pb_bytes_field(&mut q, 3, b"149.00");
        pb_bytes_field(&mut q, 4, b"149.50");
        pb_bytes_field(&mut q, 5, b"151.00");
        pb_bytes_field(&mut q, 6, b"149.00");
        pb_varint_field(&mut q, 7, 1_784_125_800);
        pb_varint_field(&mut q, 8, 1_000);
        pb_bytes_field(&mut q, 9, b"150000");
        pb_bytes_field(&mut resp, 1, &q);
    }
    resp
}

fn encode_lb_push_quote(symbol: &str, last_done: &str, timestamp: u64) -> Vec<u8> {
    let mut q = Vec::new();
    pb_bytes_field(&mut q, 1, symbol.as_bytes());
    pb_bytes_field(&mut q, 3, last_done.as_bytes());
    pb_varint_field(&mut q, 7, timestamp);
    q
}

async fn spawn_longbridge_loopback(
    rt: Handle,
    cancel: CancellationToken,
) -> (
    LongbridgeEndpoints,
    Arc<AtomicU32>,
    broadcast::Sender<Vec<u8>>,
) {
    let http_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind lb http");
    let http_addr = http_listener.local_addr().expect("lb http addr");
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind lb ws");
    let ws_addr = ws_listener.local_addr().expect("lb ws addr");
    let connect_count = Arc::new(AtomicU32::new(0));
    let (push_tx, _) = broadcast::channel::<Vec<u8>>(32);

    {
        let cancel = cancel.clone();
        let task_rt = rt.clone();
        rt.spawn(async move {
            loop {
                let stream = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    res = http_listener.accept() => match res {
                        Ok((s, _)) => s,
                        Err(_) => break,
                    }
                };
                task_rt.spawn(async move {
                    let io = TokioIo::new(stream);
                    let _ = http1::Builder::new()
                        .serve_connection(
                            io,
                            service_fn(|req: Request<Incoming>| async move {
                                let (status, body) = match req.uri().path() {
                                    "/v1/socket/token" => (
                                        StatusCode::OK,
                                        r#"{"code":0,"data":{"otp":"otp-valid-123","limit":2,"online":0}}"#,
                                    ),
                                    "/nasdaqlisted.txt" => (
                                        StatusCode::OK,
                                        "Symbol|Security Name|Market Category|Test Issue|Financial Status|Round Lot Size|ETF|NextShares\nAAPL|Apple Inc.|Q|N|N|100|N|N\nFile Creation Time: 070220261800|||||||\n",
                                    ),
                                    "/otherlisted.txt" => (
                                        StatusCode::OK,
                                        "ACT Symbol|Security Name|Exchange|CQS Symbol|ETF|Round Lot Size|Test Issue|NASDAQ Symbol\nFile Creation Time: 070220261800|||||||\n",
                                    ),
                                    _ => (StatusCode::NOT_FOUND, ""),
                                };
                                Ok::<_, Infallible>(
                                    Response::builder()
                                        .status(status)
                                        .body(BytesBody::new(Bytes::from_static(body.as_bytes())))
                                        .expect("lb http resp"),
                                )
                            }),
                        )
                        .await;
                });
            }
        });
    }

    {
        let cancel = cancel.clone();
        let connect_count = Arc::clone(&connect_count);
        let push_tx = push_tx.clone();
        let task_rt = rt.clone();
        rt.spawn(async move {
            loop {
                let stream = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    res = ws_listener.accept() => match res {
                        Ok((s, _)) => s,
                        Err(_) => break,
                    }
                };
                let connect_count = Arc::clone(&connect_count);
                let push_tx = push_tx.clone();
                let cancel = cancel.clone();
                let inner_rt = task_rt.clone();
                task_rt.spawn(async move {
                    let io = TokioIo::new(stream);
                    let _ = http1::Builder::new()
                        .serve_connection(
                            io,
                            service_fn(move |mut req: Request<Incoming>| {
                                let connect_count = Arc::clone(&connect_count);
                                let push_tx = push_tx.clone();
                                let cancel = cancel.clone();
                                let inner_rt = inner_rt.clone();
                                async move {
                                    let Ok((resp, fut)) = yawc::WebSocket::upgrade(&mut req) else {
                                        return Ok::<_, hyper::Error>(
                                            Response::builder()
                                                .status(StatusCode::OK)
                                                .body(BytesBody::empty())
                                                .expect("lb ws probe ok"),
                                        );
                                    };
                                    let mut push_rx = push_tx.subscribe();
                                    inner_rt.spawn(async move {
                                        let Ok(mut ws) = fut.await else {
                                            return;
                                        };
                                        connect_count.fetch_add(1, Ordering::SeqCst);
                                        loop {
                                            tokio::select! {
                                                biased;
                                                _ = cancel.cancelled() => break,
                                                pushed = push_rx.recv() => {
                                                    if let Ok(pq) = pushed {
                                                        let frame = encode_lb_push(
                                                            QuoteCommand::PushQuoteData as u8,
                                                            &pq,
                                                        );
                                                        if ws.send(Frame::binary(frame)).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                }
                                                next = ws.next() => {
                                                    let Some(frame) = next else {
                                                        break;
                                                    };
                                                    if frame.opcode() == OpCode::Close {
                                                        break;
                                                    }
                                                    if frame.opcode() != OpCode::Binary {
                                                        continue;
                                                    }
                                                    let Ok(DecodedFrame::Request { cmd, req_id, body, .. }) =
                                                        decode_frame(&frame.into_payload())
                                                    else {
                                                        continue;
                                                    };
                                                    match cmd {
                                                        x if x == ControlCommand::CmdHeartbeat as u8 => {
                                                            let ack = encode_lb_response(cmd, req_id, 0, &[]);
                                                            let _ = ws.send(Frame::binary(ack)).await;
                                                        }
                                                        x if x == ControlCommand::CmdAuth as u8 => {
                                                            let resp = encode_lb_response(
                                                                cmd,
                                                                req_id,
                                                                0,
                                                                &encode_lb_auth_response(),
                                                            );
                                                            let _ = ws.send(Frame::binary(resp)).await;
                                                        }
                                                        x if x == QuoteCommand::QueryUserQuoteProfile as u8 => {
                                                            let resp = encode_lb_response(
                                                                cmd,
                                                                req_id,
                                                                0,
                                                                &encode_lb_quote_profile(),
                                                            );
                                                            let _ = ws.send(Frame::binary(resp)).await;
                                                        }
                                                        x if x == QuoteCommand::QuerySecurityQuote as u8 => {
                                                            let symbols = pb_decode_repeated_strings(&body);
                                                            let resp = encode_lb_response(
                                                                cmd,
                                                                req_id,
                                                                0,
                                                                &encode_lb_security_quote_response(&symbols),
                                                            );
                                                            let _ = ws.send(Frame::binary(resp)).await;
                                                        }
                                                        x if x == QuoteCommand::Subscribe as u8 => {
                                                            let resp = encode_lb_response(cmd, req_id, 0, &[]);
                                                            let _ = ws.send(Frame::binary(resp)).await;
                                                        }
                                                        _ => {
                                                            let resp = encode_lb_response(cmd, req_id, 0, &[]);
                                                            let _ = ws.send(Frame::binary(resp)).await;
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    });
                                    Ok::<_, hyper::Error>(resp.map(|_| BytesBody::empty()))
                                }
                            }),
                        )
                        .with_upgrades()
                        .await;
                });
            }
        });
    }

    let endpoints = LongbridgeEndpoints {
        http_origin: format_smolstr!("http://{http_addr}"),
        ws_origin: format_smolstr!("ws://{ws_addr}/v2"),
        nasdaq_listed_url: format_smolstr!("http://{http_addr}/nasdaqlisted.txt"),
        other_listed_url: format_smolstr!("http://{http_addr}/otherlisted.txt"),
        heartbeat_interval: Duration::from_secs(30),
        liveness_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(3),
    };
    (endpoints, connect_count, push_tx)
}

struct LoopbackProbeAdapter {
    id: VenueId,
    probe: VenueProbeTarget,
}

impl VenueAdapter for LoopbackProbeAdapter {
    fn venue_id(&self) -> VenueId {
        self.id
    }

    fn probe_target(&self, _ctx: &VenueContext) -> Option<VenueProbeTarget> {
        Some(self.probe.clone())
    }

    fn load_catalog<'a>(
        &'a self,
        _ctx: &'a VenueContext,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<LoadedCatalog, MarketError>> {
        Box::pin(async {
            Ok(LoadedCatalog {
                scopes: Vec::new(),
                listings: Vec::new(),
            })
        })
    }

    fn disconnect(&self) {}

    fn supported_timeframes(&self, _route: &VenueRoute) -> Result<Vec<TimeFrame>, MarketError> {
        Ok(vec![TimeFrame::Minute1])
    }

    fn supported_adjustments(&self, _route: &VenueRoute) -> Result<Vec<Adjustment>, MarketError> {
        Ok(vec![Adjustment::None])
    }

    fn order_book_depth(&self, _route: &VenueRoute) -> Result<u16, MarketError> {
        Ok(20)
    }

    fn market_feed(&self) -> Option<&dyn MarketFeedAdapter> {
        None
    }

    fn perp_stats(&self) -> Option<&dyn PerpStatsAdapter> {
        None
    }

    fn prediction_feed(&self) -> Option<&dyn PredictionAdapter> {
        None
    }

    fn hyperliquid_wallet(&self) -> Option<&dyn HyperliquidWalletAdapter> {
        None
    }
}

async fn recv_stream_close_reason<T>(stream: &mut DataStream<T>) -> StreamCloseReason {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), stream.recv()).await {
            Ok(Some(StreamEvent::Status(StreamState::Closed(reason)))) => return reason,
            Ok(Some(_)) => continue,
            Ok(None) => panic!("stream ended without Closed(reason)"),
            Err(_) => continue,
        }
    }
    panic!("timed out waiting for StreamState::Closed");
}

async fn next_stream_item<T>(stream: &mut DataStream<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), stream.recv()).await {
            Ok(Some(StreamEvent::Item(item))) => return item,
            Ok(Some(_)) => continue,
            Ok(None) => panic!("stream closed before item"),
            Err(_) => continue,
        }
    }
    panic!("timed out waiting for StreamEvent::Item");
}

async fn next_text_ws_message(stream: &mut DataStream<WsMessage>) -> SmolStr {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), stream.recv()).await {
            Ok(Some(StreamEvent::Item(WsMessage::Text(text)))) => return text,
            Ok(Some(StreamEvent::Item(WsMessage::Ping(_) | WsMessage::Pong(_)))) => continue,
            Ok(Some(StreamEvent::Status(_) | StreamEvent::GapDetected)) => continue,
            Ok(Some(other)) => panic!("unexpected ws item: {other:?}"),
            Ok(None) => panic!("stream closed before text item"),
            Err(_) => continue,
        }
    }
    panic!("timed out waiting for WsMessage::Text");
}

async fn wait_cond(mut pred: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if pred() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition not satisfied within timeout");
}

#[test]
fn kytrix_proxy_and_venue_isolation_zero_collateral_invariants() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio rt");
    let rt_handle = rt.handle().clone();

    rt.block_on(async move {
        let tmp = TempDir::new().expect("tempdir");
        let secrets = Arc::new(InMemorySecretStore::new());
        secrets
            .set(&app_key_secret_key(), Zeroizing::new("us_key".to_owned()))
            .await
            .expect("lb key");
        secrets
            .set(
                &app_secret_secret_key(),
                Zeroizing::new("lb_secret".to_owned()),
            )
            .await
            .expect("lb secret");
        secrets
            .set(
                &access_token_secret_key(),
                Zeroizing::new("lb_token".to_owned()),
            )
            .await
            .expect("lb token");

        let (config_hub, _) = ConfigHub::open_at(
            tmp.path().join("config.json"),
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
        )
        .expect("config hub");
        let config = Arc::new(config_hub);
        let mut net_rx = config.subscribe_network();
        let venues_rx = config.subscribe_venues();
        config
            .update(|cfg: &mut AppConfig| {
                cfg.network.default_route = ProxyRoute::System;
                cfg.venues.longbridge_has_credentials = true;
                Ok(())
            })
            .expect("init config");
        let initial_net_gen = net_rx.borrow_and_update().generation;

        let srv_cancel = CancellationToken::new();
        let (sys_proxy_addr, sys_proxy_conns, sys_proxy_cancel) =
            spawn_loopback_http_proxy(rt_handle.clone()).await;
        let (named_proxy_addr, named_proxy_conns, named_proxy_cancel) =
            spawn_loopback_http_proxy(rt_handle.clone()).await;
        let (ws_srv_addr, _ws_srv_conns) =
            spawn_loopback_ws_echo_server(rt_handle.clone(), srv_cancel.clone()).await;
        let (okx_probe_addr, okx_probe_hits, okx_probe_cancel) =
            spawn_loopback_probe_http_server(rt_handle.clone()).await;
        let (bn_probe_addr, _bn_probe_hits, bn_probe_cancel) =
            spawn_loopback_probe_http_server(rt_handle.clone()).await;
        let (lb_endpoints, lb_ws_connects, lb_push_tx) =
            spawn_longbridge_loopback(rt_handle.clone(), srv_cancel.clone()).await;
        let kytrix_srv = LoopbackKytrixServer::start(rt_handle.clone()).await;

        let sys_proxy_provider = Arc::new(CountingSystemProxy::new(
            1,
            ResolvedProxy::Http(ProxyEndpoint {
                host: SmolStr::new_static("127.0.0.1"),
                port: sys_proxy_addr.port(),
                auth: None,
            }),
        ));
        let initial_table =
            build_proxy_table(&config.current().network, secrets.as_ref()).await;
        let transport = Arc::new(TransportHub::with_system_proxy(
            TransportPolicy {
                allow_plaintext: true,
                ..TransportPolicy::default()
            },
            initial_table,
            Arc::clone(&sys_proxy_provider) as Arc<dyn SystemProxyProvider>,
        ));

        let (sync_gen_tx, sync_gen_rx) = watch::channel(initial_net_gen);
        let transport_sync = Arc::clone(&transport);
        let secrets_sync = Arc::clone(&secrets);
        let sync_cancel = transport.lifecycle().token();
        let sync_handle = rt_handle.spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = sync_cancel.cancelled() => break,
                    res = net_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        let snap = net_rx.borrow_and_update().clone();
                        let next_table =
                            build_proxy_table(&snap.settings, secrets_sync.as_ref()).await;
                        let outcome = transport_sync.router().update_table(next_table);
                        if outcome.changed {
                            transport_sync.evict_stale();
                        }
                        let _ = sync_gen_tx.send(snap.generation);
                    }
                }
            }
        });

        let okx_probe_url = Url::parse(&format!("http://{okx_probe_addr}/probe")).expect("okx url");
        let bn_probe_url = Url::parse(&format!("http://{bn_probe_addr}/probe")).expect("bn url");
        let okx_route_key = RouteKey::new_static(ROUTE_OKX);
        let bn_route_key = RouteKey::new_static(ROUTE_BINANCE);

        let lb_adapter = Arc::new(LongbridgeAdapter::with_endpoints(lb_endpoints));
        let okx_adapter = Arc::new(LoopbackProbeAdapter {
            id: VenueId::Okx,
            probe: VenueProbeTarget {
                route_key: okx_route_key.clone(),
                url: okx_probe_url.clone(),
                label: SmolStr::new_static("OKX"),
                short_label: SmolStr::new_static("OKX"),
            },
        });
        let bn_adapter = Arc::new(LoopbackProbeAdapter {
            id: VenueId::Binance,
            probe: VenueProbeTarget {
                route_key: bn_route_key.clone(),
                url: bn_probe_url,
                label: SmolStr::new_static("Binance"),
                short_label: SmolStr::new_static("BN"),
            },
        });

        let market_hub = MarketHub::new(
            rt_handle.clone(),
            Arc::clone(&transport),
            venues_rx,
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            vec![bn_adapter, okx_adapter, Arc::clone(&lb_adapter) as Arc<dyn VenueAdapter>],
            ReconnectPolicy::default(),
        );
        market_hub.load(VenueId::Okx).await.expect("load okx");
        wait_cond(|| okx_probe_hits.load(Ordering::SeqCst) >= 1).await;
        market_hub.load(VenueId::Binance).await.expect("load bn");
        market_hub
            .load(VenueId::Longbridge)
            .await
            .expect("load lb");

        let auth_client = Arc::new(AuthClient::new(
            kytrix_srv.endpoints(),
            Arc::clone(&transport),
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            rt_handle.clone(),
        ));
        let (started, completion) = auth_client.start_browser_login().await.expect("start login");
        let parsed = Url::parse(started.authorize_url.as_str()).expect("auth url");
        let mut redirect_uri = String::new();
        let mut oauth_state = String::new();
        for (k, v) in parsed.query_pairs() {
            if k == "redirect_uri" {
                redirect_uri = v.into_owned();
            } else if k == "state" {
                oauth_state = v.into_owned();
            }
        }
        let cb_port = Url::parse(&redirect_uri)
            .expect("redir url")
            .port()
            .expect("cb port");
        let code = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let mut cb_conn = TcpStream::connect(("127.0.0.1", cb_port))
            .await
            .expect("connect cb");
        cb_conn
            .write_all(
                format!(
                    "GET /oauth/callback?code={code}&state={oauth_state} HTTP/1.1\r\nHost: 127.0.0.1:{cb_port}\r\nConnection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .expect("write cb");
        let mut cb_buf = Vec::new();
        let _ = cb_conn.read_to_end(&mut cb_buf).await;
        assert!(
            String::from_utf8_lossy(&cb_buf).starts_with("HTTP/1.1 200 OK"),
            "callback response: {}",
            String::from_utf8_lossy(&cb_buf)
        );
        let _ = completion.await.expect("complete login");

        let kytrix_client = KytrixClient::new(
            Arc::clone(&auth_client),
            Arc::clone(&transport),
            kytrix_srv.endpoints(),
            rt_handle.clone(),
        );
        let mut kytrix_news = kytrix_client.subscribe_news().await.expect("kytrix news");
        assert_eq!(kytrix_srv.ws_connection_count(), 1);

        let lb_listing = ListingKey::new(
            VenueRoute::new_static(VenueId::Longbridge, LONGBRIDGE_US),
            "AAPL/USD",
        );
        let mut lb_ticker = market_hub
            .subscribe_ticker(lb_listing.clone())
            .await
            .expect("lb ticker");
        assert_eq!(lb_ws_connects.load(Ordering::SeqCst), 1);

        let cancel = CancellationToken::new();
        let okx_ws_key = WsConnKey {
            venue: VenueId::Okx,
            scope: SmolStr::new_static("spot"),
            url: format_smolstr!("ws://{ws_srv_addr}/ws"),
        };
        let bn_spot_key = WsConnKey {
            venue: VenueId::Binance,
            scope: SmolStr::new_static(BINANCE_SPOT),
            url: format_smolstr!("ws://{ws_srv_addr}/ws"),
        };
        let bn_perp_key = WsConnKey {
            venue: VenueId::Binance,
            scope: SmolStr::new_static(BINANCE_USD_M_PERP),
            url: format_smolstr!("ws://{ws_srv_addr}/ws"),
        };

        let okx_ws = market_hub
            .ws_pool()
            .get_or_connect(
                okx_ws_key.clone(),
                okx_route_key.clone(),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
            .expect("okx ws");
        let mut okx_sub = okx_ws.subscribe(8, None, None).expect("okx sub");

        let bn_spot_ws = market_hub
            .ws_pool()
            .get_or_connect(
                bn_spot_key.clone(),
                bn_route_key.clone(),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
            .expect("bn spot ws");
        let mut bn_spot_sub = bn_spot_ws.subscribe(8, None, None).expect("bn spot sub");

        let bn_perp_ws = market_hub
            .ws_pool()
            .get_or_connect(
                bn_perp_key.clone(),
                bn_route_key.clone(),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
            .expect("bn perp ws");
        let mut bn_perp_sub = bn_perp_ws.subscribe(8, None, None).expect("bn perp sub");

        let _ = transport
            .http()
            .send(
                HttpRequest::get(okx_route_key.clone(), okx_probe_url.clone(), HttpProfile::api()),
                &cancel,
            )
            .await
            .expect("okx http warm");
        let kytrix_ws_url = kytrix_srv.endpoints().ws_url;
        let okx_resolved = transport
            .router()
            .resolve(&okx_route_key, &okx_probe_url)
            .expect("okx resolved");
        let kytrix_resolved = transport
            .router()
            .resolve(&ROUTE_KEY_KYTRIX, &kytrix_ws_url)
            .expect("kytrix resolved");
        let account_resolved = transport
            .router()
            .resolve(&ROUTE_KEY_ACCOUNT, &kytrix_srv.endpoints().account_origin)
            .expect("account resolved");
        let okx_http_client_0 = transport
            .http_pool()
            .client(&okx_route_key, &okx_resolved, HttpProfile::api())
            .expect("okx http client");
        let kytrix_ws_client_0 = transport
            .ws_pool()
            .client(&ROUTE_KEY_KYTRIX, &kytrix_resolved)
            .expect("kytrix ws client");
        let okx_ws_client_0 = transport
            .ws_pool()
            .client(&okx_route_key, &okx_resolved)
            .expect("okx ws client");
        let _account_http_client_0 = transport
            .http_pool()
            .client(&ROUTE_KEY_ACCOUNT, &account_resolved, HttpProfile::api())
            .expect("account http client");
        let _ = transport
            .prober()
            .probe(&okx_route_key, &okx_probe_url, &cancel)
            .await
            .expect("okx probe warm");

        let okx_probes_before_1 = okx_probe_hits.load(Ordering::SeqCst);
        let os_resolves_before_1 = sys_proxy_provider.resolve_calls();
        let sys_proxy_conns_before_1 = sys_proxy_conns.load(Ordering::Acquire);
        let prober_len_before_1 = transport.prober().pooled_len();
        assert!(sys_proxy_conns_before_1 >= 4);

        let target_gen_1 = *sync_gen_rx.borrow() + 1;
        config
            .update(|cfg: &mut AppConfig| {
                cfg.network
                    .route_overrides
                    .insert(SmolStr::new_static(ROUTE_BINANCE), ProxyRoute::Direct);
                Ok(())
            })
            .expect("binance direct");
        wait_cond(|| *sync_gen_rx.borrow() >= target_gen_1).await;

        wait_cond(|| bn_spot_ws.is_closed() && bn_perp_ws.is_closed()).await;
        assert_eq!(
            recv_stream_close_reason(bn_spot_sub.stream_mut()).await,
            StreamCloseReason::RouteChanged
        );
        assert_eq!(
            recv_stream_close_reason(bn_perp_sub.stream_mut()).await,
            StreamCloseReason::RouteChanged
        );
        assert!(!okx_ws.is_closed());
        assert_eq!(okx_probe_hits.load(Ordering::SeqCst), okx_probes_before_1);
        assert_eq!(transport.prober().pooled_len(), prober_len_before_1);
        assert_eq!(lb_ws_connects.load(Ordering::SeqCst), 1);
        assert_eq!(kytrix_srv.ws_connection_count(), 1);
        assert_eq!(sys_proxy_provider.resolve_calls(), os_resolves_before_1);

        let okx_http_client_1 = transport
            .http_pool()
            .client(&okx_route_key, &okx_resolved, HttpProfile::api())
            .expect("okx http still cached");
        let kytrix_ws_client_1 = transport
            .ws_pool()
            .client(&ROUTE_KEY_KYTRIX, &kytrix_resolved)
            .expect("kytrix ws still cached");
        let okx_ws_client_1 = transport
            .ws_pool()
            .client(&okx_route_key, &okx_resolved)
            .expect("okx ws still cached");
        let _ = (&okx_http_client_0, &okx_http_client_1);
        let _ = (&kytrix_ws_client_0, &kytrix_ws_client_1);
        let _ = (&okx_ws_client_0, &okx_ws_client_1);
        assert!(transport.http_pool().len() >= 2);
        assert!(transport.ws_pool().len() >= 2);

        okx_ws
            .send(WsMessage::Text(SmolStr::new_static("okx:alive:1")))
            .await
            .expect("okx send 1");
        assert_eq!(
            next_text_ws_message(okx_sub.stream_mut()).await,
            "okx:alive:1"
        );
        kytrix_srv.push_news("kytrix:alive:1");
        match next_stream_item(&mut kytrix_news).await {
            NewsEvent::Item(item) => assert_eq!(item.content.as_str(), "kytrix:alive:1"),
            other => panic!("expected NewsEvent::Item, got {other:?}"),
        }
        let _ = lb_push_tx.send(encode_lb_push_quote("AAPL.US", "155.00", 1_784_125_810));
        assert_eq!(
            next_stream_item(&mut lb_ticker).await.last,
            parse_decimal("155.00").expect("dec")
        );

        let mut router_rx = transport.router().subscribe();
        let _ = router_rx.borrow_and_update();

        let target_gen_2a = *sync_gen_rx.borrow() + 1;
        config
            .update(|cfg: &mut AppConfig| {
                cfg.network.upsert_proxy(
                    SmolStr::new_static("unused-hk"),
                    NamedProxyConfig {
                        protocol: ProxyProtocol::Http,
                        host: SmolStr::new_static("127.0.0.1"),
                        port: 19991,
                        username: Some(SmolStr::new_static("u1")),
                        has_password: true,
                        resolve_dns_at_remote: false,
                    },
                )?;
                Ok(())
            })
            .expect("add unused");
        wait_cond(|| *sync_gen_rx.borrow() >= target_gen_2a).await;

        let target_gen_2b = *sync_gen_rx.borrow() + 1;
        secrets
            .set(
                &SecretKey::ProxyPassword(SmolStr::new_static("unused-hk")),
                Zeroizing::new("unused-pw".to_owned()),
            )
            .await
            .expect("set unused pw");
        config.bump_network_secrets();
        wait_cond(|| *sync_gen_rx.borrow() >= target_gen_2b).await;

        let target_gen_2c = *sync_gen_rx.borrow() + 1;
        config
            .update(|cfg: &mut AppConfig| {
                cfg.network.remove_proxy("unused-hk")?;
                Ok(())
            })
            .expect("del unused");
        wait_cond(|| *sync_gen_rx.borrow() >= target_gen_2c).await;

        assert!(!router_rx.has_changed().unwrap_or(true));
        assert!(!okx_ws.is_closed());
        assert_eq!(lb_ws_connects.load(Ordering::SeqCst), 1);
        assert_eq!(kytrix_srv.ws_connection_count(), 1);

        secrets
            .set(
                &SecretKey::ProxyPassword(SmolStr::new_static("bn-auth")),
                Zeroizing::new("pw-1".to_owned()),
            )
            .await
            .expect("bn pw-1");
        let target_gen_3a = *sync_gen_rx.borrow() + 1;
        config
            .update(|cfg: &mut AppConfig| {
                cfg.network.upsert_proxy(
                    SmolStr::new_static("bn-auth"),
                    NamedProxyConfig {
                        protocol: ProxyProtocol::Http,
                        host: SmolStr::new_static("127.0.0.1"),
                        port: named_proxy_addr.port(),
                        username: Some(SmolStr::new_static("trader")),
                        has_password: true,
                        resolve_dns_at_remote: false,
                    },
                )?;
                cfg.network.route_overrides.insert(
                    SmolStr::new_static(ROUTE_BINANCE),
                    ProxyRoute::Named {
                        name: SmolStr::new_static("bn-auth"),
                    },
                );
                Ok(())
            })
            .expect("assign bn-auth");
        wait_cond(|| *sync_gen_rx.borrow() >= target_gen_3a).await;

        let named_conns_before = named_proxy_conns.load(Ordering::Acquire);
        let bn_spot_ws_2 = market_hub
            .ws_pool()
            .get_or_connect(
                bn_spot_key.clone(),
                bn_route_key.clone(),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
            .expect("bn spot 2");
        let mut bn_spot_sub_2 = bn_spot_ws_2.subscribe(8, None, None).expect("bn sub 2");
        assert!(named_proxy_conns.load(Ordering::Acquire) > named_conns_before);

        secrets
            .set(
                &SecretKey::ProxyPassword(SmolStr::new_static("bn-auth")),
                Zeroizing::new("pw-2".to_owned()),
            )
            .await
            .expect("bn pw-2");
        let target_gen_3b = *sync_gen_rx.borrow() + 1;
        config.bump_network_secrets();
        wait_cond(|| *sync_gen_rx.borrow() >= target_gen_3b).await;

        wait_cond(|| bn_spot_ws_2.is_closed()).await;
        assert_eq!(
            recv_stream_close_reason(bn_spot_sub_2.stream_mut()).await,
            StreamCloseReason::RouteChanged
        );
        assert!(!okx_ws.is_closed());
        assert_eq!(lb_ws_connects.load(Ordering::SeqCst), 1);
        assert_eq!(kytrix_srv.ws_connection_count(), 1);

        let bn_spot_ws_3 = market_hub
            .ws_pool()
            .get_or_connect(
                bn_spot_key,
                bn_route_key.clone(),
                HeaderMap::new(),
                None,
                &cancel,
            )
            .await
            .expect("bn spot 3");
        let mut bn_spot_sub_3 = bn_spot_ws_3.subscribe(8, None, None).expect("bn sub 3");
        let bn_perp_ws_3 = market_hub
            .ws_pool()
            .get_or_connect(bn_perp_key, bn_route_key, HeaderMap::new(), None, &cancel)
            .await
            .expect("bn perp 3");

        config
            .update(|cfg: &mut AppConfig| {
                cfg.venues.binance_spot_http = BinanceSpotHttpOrigin::Api1;
                Ok(())
            })
            .expect("bn http origin");
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!bn_spot_ws_3.is_closed());
        assert!(!bn_perp_ws_3.is_closed());
        assert!(!okx_ws.is_closed());
        assert_eq!(lb_ws_connects.load(Ordering::SeqCst), 1);
        assert_eq!(kytrix_srv.ws_connection_count(), 1);

        config
            .update(|cfg: &mut AppConfig| {
                cfg.venues.binance_spot_ws = BinanceSpotWsOrigin::Port443;
                Ok(())
            })
            .expect("bn ws origin");
        wait_cond(|| bn_spot_ws_3.is_closed()).await;
        assert_eq!(
            recv_stream_close_reason(bn_spot_sub_3.stream_mut()).await,
            StreamCloseReason::RouteChanged
        );
        assert!(!bn_perp_ws_3.is_closed());
        assert!(!okx_ws.is_closed());
        assert_eq!(lb_ws_connects.load(Ordering::SeqCst), 1);
        assert_eq!(kytrix_srv.ws_connection_count(), 1);

        config
            .update(|cfg: &mut AppConfig| {
                cfg.venues.okx_region = OkxRegion::Europe;
                Ok(())
            })
            .expect("okx region");
        wait_cond(|| okx_ws.is_closed()).await;
        assert_eq!(
            recv_stream_close_reason(okx_sub.stream_mut()).await,
            StreamCloseReason::RouteChanged
        );
        assert!(!bn_perp_ws_3.is_closed());
        assert_eq!(lb_ws_connects.load(Ordering::SeqCst), 1);
        assert_eq!(kytrix_srv.ws_connection_count(), 1);

        config
            .update(|cfg: &mut AppConfig| {
                cfg.venues.longbridge_region = LongbridgeRegion::China;
                Ok(())
            })
            .expect("lb region");
        assert_eq!(
            recv_stream_close_reason(&mut lb_ticker).await,
            StreamCloseReason::RouteChanged
        );
        assert!(!bn_perp_ws_3.is_closed());
        assert_eq!(kytrix_srv.ws_connection_count(), 1);

        let mut lb_ticker_2 = market_hub
            .subscribe_ticker(lb_listing)
            .await
            .expect("lb ticker 2");
        assert_eq!(lb_ws_connects.load(Ordering::SeqCst), 2);
        config.bump_longbridge_credentials();
        assert_eq!(
            recv_stream_close_reason(&mut lb_ticker_2).await,
            StreamCloseReason::Authentication
        );
        assert!(!bn_perp_ws_3.is_closed());
        assert_eq!(kytrix_srv.ws_connection_count(), 1);
        kytrix_srv.push_news("kytrix:alive:final");
        match next_stream_item(&mut kytrix_news).await {
            NewsEvent::Item(item) => assert_eq!(item.content.as_str(), "kytrix:alive:final"),
            other => panic!("expected NewsEvent::Item, got {other:?}"),
        }

        kytrix_client.shutdown();
        market_hub.disconnect(VenueId::Binance).await;
        market_hub.disconnect(VenueId::Okx).await;
        market_hub.disconnect(VenueId::Longbridge).await;
        transport.lifecycle().cancel();
        srv_cancel.cancel();
        sys_proxy_cancel.cancel();
        named_proxy_cancel.cancel();
        okx_probe_cancel.cancel();
        bn_probe_cancel.cancel();
        kytrix_srv.shutdown();
        let _ = sync_handle.await;
    });
}

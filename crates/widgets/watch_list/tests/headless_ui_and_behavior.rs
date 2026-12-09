use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ahash::AHashMap;
use app_config::{
    market_participants::{credentials::LongbridgeCredentials, settings::VenueSettings},
    settings::Config,
    widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        FollowGroup, PaneContentSpec, PaneSpec, SplitOrientation, SplitRatio,
        WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument,
    },
};
use app_config_provider::notification::ConfigNotification;
use i18n::language::codes::LanguageCode;
use market_participants_connector::{
    adapter::{
        request::ProtocolRequest,
        response::{NativeListing, NativeTicker, ProtocolEvent, ProtocolResponse},
    },
    catalog::{batch::CatalogEntry, store::Catalog, test_support as cat},
    connector::{MarketParticipantsConnector, MarketParticipantsConnectorInput},
    error::MarketParticipantError,
    runtime::MarketParticipantNetworkSnapshot,
    test_support::{FakeMarketAdapter, definitions, subscription_channel},
};
use market_participants_model::{
    decimal::{Price, Quantity},
    identifier::{VenueId, VenueScopeId},
    listing::{
        listing_impl::ListingStatus,
        route::{VenueListingKey, VenueRoute},
    },
    market::selection::InstrumentSelection,
    routing::CapabilityId,
};
use network::transport::hub::{TransportHub, TransportPolicy};
use parking_lot::Mutex;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::mpsc::UnboundedSender;
use ui_core::{
    event::Modifiers,
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use ui_kit::kit::IconName;
use watch_list::{MAX_WATCH_LIST_ENTRIES, WatchListConfig, WatchListWidget};
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_not_blank, assert_not_contains_text,
        assert_region_changed, assert_region_non_uniform, find_node_by_text,
    },
};

type EventSender = UnboundedSender<Result<ProtocolEvent, MarketParticipantError>>;

struct FakeMarketRig {
    connector: Arc<MarketParticipantsConnector>,
    binance_route: VenueRoute,
    longbridge_route: VenueRoute,
    fetch_answers:
        Arc<Mutex<AHashMap<VenueListingKey, Result<NativeTicker, MarketParticipantError>>>>,
    subscribe_errors: Arc<Mutex<AHashMap<VenueListingKey, MarketParticipantError>>>,
    channels: Arc<Mutex<AHashMap<VenueListingKey, Vec<EventSender>>>>,
    subscribe_counts: Arc<Mutex<AHashMap<VenueListingKey, usize>>>,
}

impl FakeMarketRig {
    fn new(runtime: tokio::runtime::Handle) -> Self {
        let mut config = Config::default();
        if let Some(VenueSettings::Longbridge(settings)) =
            config.venues.get_mut(&VenueId::Longbridge)
        {
            settings.credentials = Some(LongbridgeCredentials {
                app_key: SmolStr::new_static("test-app-key"),
                app_secret: SmolStr::new_static("test-app-secret"),
                access_token: SmolStr::new_static("test-access-token"),
            });
        }
        let snapshot = Arc::new(MarketParticipantNetworkSnapshot::new(config));
        let notification = ConfigNotification::new(snapshot);
        let catalog = Arc::new(Catalog::new());

        let fetch_answers: Arc<
            Mutex<AHashMap<VenueListingKey, Result<NativeTicker, MarketParticipantError>>>,
        > = Arc::new(Mutex::new(AHashMap::new()));
        let subscribe_errors: Arc<Mutex<AHashMap<VenueListingKey, MarketParticipantError>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let channels: Arc<Mutex<AHashMap<VenueListingKey, Vec<EventSender>>>> =
            Arc::new(Mutex::new(AHashMap::new()));
        let subscribe_counts: Arc<Mutex<AHashMap<VenueListingKey, usize>>> =
            Arc::new(Mutex::new(AHashMap::new()));

        let binance = Arc::new(FakeMarketAdapter::new(VenueId::Binance));
        let longbridge = Arc::new(FakeMarketAdapter::new(VenueId::Longbridge));

        for adapter in [&binance, &longbridge] {
            let fetch_map = Arc::clone(&fetch_answers);
            adapter.on_execute(move |_route, req| match req {
                ProtocolRequest::FetchTicker(query) => {
                    let answer = fetch_map
                        .lock()
                        .get(&query.listing)
                        .cloned()
                        .unwrap_or_else(|| Err(MarketParticipantError::ServiceClosed));
                    answer.map(|ticker| {
                        ProtocolResponse::Ticker(NativeListing::new(query.listing, ticker))
                    })
                }
                _ => Err(MarketParticipantError::Configuration(SmolStr::new_static(
                    "unexpected execute request",
                ))),
            });

            let err_map = Arc::clone(&subscribe_errors);
            let ch_map = Arc::clone(&channels);
            let count_map = Arc::clone(&subscribe_counts);
            adapter.on_subscribe(move |_route, req| match req {
                ProtocolRequest::SubscribeTicker(query) => {
                    *count_map.lock().entry(query.listing.clone()).or_insert(0) += 1;
                    if let Some(err) = err_map.lock().get(&query.listing).cloned() {
                        return Err(err);
                    }
                    let (tx, handle) = subscription_channel();
                    ch_map.lock().entry(query.listing).or_default().push(tx);
                    Ok(handle)
                }
                _ => Err(MarketParticipantError::Configuration(SmolStr::new_static(
                    "unexpected subscribe request",
                ))),
            });
        }

        let connector = Arc::new(
            MarketParticipantsConnector::new_with_fake_adapters(
                MarketParticipantsConnectorInput::new(
                    Arc::new(TransportHub::new(TransportPolicy::default())),
                    notification,
                )
                .with_runtime(runtime),
                catalog,
                vec![binance, longbridge],
            )
            .expect("build fake connector"),
        );

        let binance_route = VenueRoute::new(
            VenueId::Binance,
            VenueScopeId::new("spot").expect("spot scope"),
        );
        let longbridge_route = VenueRoute::new(
            VenueId::Longbridge,
            VenueScopeId::new("us").expect("us scope"),
        );

        Self {
            connector,
            binance_route,
            longbridge_route,
            fetch_answers,
            subscribe_errors,
            channels,
            subscribe_counts,
        }
    }

    fn load_binance(&self, entries: Vec<CatalogEntry>) {
        self.connector
            .load_fixture(
                &definitions(&[VenueId::Binance]),
                &[],
                &[(self.binance_route.clone(), entries)],
            )
            .expect("load binance fixture");
    }

    fn load_longbridge(&self, entries: Vec<CatalogEntry>) {
        self.connector
            .load_fixture(
                &definitions(&[VenueId::Longbridge]),
                &[],
                &[(self.longbridge_route.clone(), entries)],
            )
            .expect("load longbridge fixture");
    }

    fn set_fetch_ok(&self, key: VenueListingKey, ticker: NativeTicker) {
        self.fetch_answers.lock().insert(key, Ok(ticker));
    }

    fn set_fetch_err(&self, key: VenueListingKey, error: MarketParticipantError) {
        self.fetch_answers.lock().insert(key, Err(error));
    }

    fn clear_subscribe_err(&self, key: &VenueListingKey) {
        self.subscribe_errors.lock().remove(key);
    }

    fn push_ticker(&self, key: &VenueListingKey, ticker: NativeTicker) {
        let senders = self.channels.lock().get(key).cloned().unwrap_or_default();
        assert!(
            !senders.is_empty(),
            "expected active subscription for {key:?}"
        );
        if let Some(last) = senders.last() {
            let _ = last.send(Ok(ProtocolEvent::Ticker(NativeListing::new(
                key.clone(),
                ticker,
            ))));
        }
    }

    fn push_error(&self, key: &VenueListingKey, error: MarketParticipantError) {
        let senders = self.channels.lock().get(key).cloned().unwrap_or_default();
        assert!(
            !senders.is_empty(),
            "expected active subscription for {key:?}"
        );
        if let Some(last) = senders.last() {
            let _ = last.send(Err(error));
        }
    }

    fn subscribe_count(&self, key: &VenueListingKey) -> usize {
        self.subscribe_counts.lock().get(key).copied().unwrap_or(0)
    }
}

fn binance_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> CatalogEntry {
    cat::entry(route, cat::spot_token("binance", base, quote), symbol)
}

fn longbridge_entry(route: &VenueRoute, base: &str, quote: &str, symbol: &str) -> CatalogEntry {
    cat::entry(
        route,
        cat::spot(cat::currency(base), cat::currency(quote)),
        symbol,
    )
}

fn native_ticker(
    monotonic_id: Option<i64>,
    open: &str,
    close: &str,
    quantity: Option<&str>,
    notional: Option<&str>,
) -> NativeTicker {
    NativeTicker {
        monotonic_id,
        open: open.parse::<Price>().expect("open price"),
        high: None,
        low: None,
        close: close.parse::<Price>().expect("close price"),
        traded_quantity: quantity.map(|q| q.parse::<Quantity>().expect("qty")),
        traded_notional: notional.map(|n| n.parse::<Quantity>().expect("notional")),
    }
}

fn decode_saved_watch_list_config(harness: &WidgetTestHarness) -> WatchListConfig {
    let doc = harness
        .spy
        .last_saved_document()
        .expect("saved workspace document");
    let entry = doc.entries.first().expect("workspace entry");
    fn find_widget(layout: &WorkspaceLayout) -> Option<WatchListConfig> {
        match layout {
            WorkspaceLayout::Pane { pane } => match &pane.content {
                PaneContentSpec::Widget { widget_id, config }
                    if widget_id.as_str() == "kytrix.watch_list" =>
                {
                    Some(app_config::widget::decode_or_default::<WatchListConfig>(
                        config.clone(),
                    ))
                }
                _ => None,
            },
            WorkspaceLayout::Split { head, tail, .. } => {
                find_widget(head).or_else(|| find_widget(tail))
            }
        }
    }
    find_widget(&entry.layout).expect("watch_list pane in saved document")
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct FollowSpyConfig;

impl WidgetConfig for FollowSpyConfig {
    const SCHEMA_VERSION: WidgetConfigSchemaVersion = WidgetConfigSchemaVersion::V1;
}

struct FollowSpyShared {
    received: Mutex<Vec<InstrumentSelection>>,
    outbound: Mutex<Option<InstrumentSelection>>,
    received_count: AtomicUsize,
}

impl FollowSpyShared {
    fn new() -> Self {
        Self {
            received: Mutex::new(Vec::new()),
            outbound: Mutex::new(None),
            received_count: AtomicUsize::new(0),
        }
    }
}

struct FollowSpyWidget {
    shared: Arc<FollowSpyShared>,
}

impl Widget for FollowSpyWidget {
    type Config = FollowSpyConfig;
    type Warm = ();

    const DESCRIPTOR: WidgetDescriptor = WidgetDescriptor::new(
        WidgetId::new_static("kytrix.test_follow_spy"),
        "widget.names.empty",
        WidgetCategory::Market,
        IconName::Eye,
        FollowSpyConfig::SCHEMA_VERSION,
    )
    .with_instrument_role(InstrumentRole::PublishAndHighlight(
        InstrumentCapabilitySpec::new(CapabilityId::Tickers),
    ));

    fn mount(_init: WidgetInit<Self::Config, Self::Warm>, ctx: &mut WidgetContext<'_>) -> Self {
        let shared = ctx
            .host
            .service::<FollowSpyShared>()
            .expect("follow spy shared service");
        ctx.set_status(WidgetStatusState::Ready, true);
        Self { shared }
    }

    fn poll_async(&mut self, ctx: &mut WidgetContext<'_>) {
        if let Some(sel) = self.shared.outbound.lock().take() {
            ctx.publish_follow(sel);
        }
    }

    fn on_follow_instrument(
        &mut self,
        selection: &InstrumentSelection,
        _ctx: &mut WidgetContext<'_>,
    ) -> FollowOutcome {
        self.shared.received.lock().push(selection.clone());
        self.shared.received_count.fetch_add(1, Ordering::AcqRel);
        FollowOutcome::Accepted
    }

    fn config(&self) -> Self::Config {
        FollowSpyConfig
    }
}

#[test]
fn config_validation_rejects_duplicates_and_over_capacity() {
    let empty: WatchListConfig = serde_json::from_str("{}").expect("empty default config");
    assert!(empty.entries.is_empty());

    let route = cat::spot_route();
    let k1 = cat::listing_key(&route, "BTCUSDT");
    let k2 = cat::listing_key(&route, "ETHUSDT");

    let valid = WatchListConfig {
        entries: vec![k1.clone(), k2.clone()],
    };
    let encoded = VersionedWidgetConfig::encode(&valid).expect("encode config");
    assert_eq!(encoded.decode::<WatchListConfig>(), valid);

    let duplicate_json = serde_json::json!({ "entries": [k1, k1] }).to_string();
    assert!(
        serde_json::from_str::<WatchListConfig>(&duplicate_json).is_err(),
        "duplicate entries must be rejected"
    );

    let exact_100: Vec<VenueListingKey> = (0..MAX_WATCH_LIST_ENTRIES)
        .map(|i| cat::listing_key(&route, &format!("SYM{i}USDT")))
        .collect();
    let exact_json = serde_json::json!({ "entries": exact_100 }).to_string();
    let decoded_100: WatchListConfig =
        serde_json::from_str(&exact_json).expect("100 entries must succeed");
    assert_eq!(decoded_100.entries.len(), MAX_WATCH_LIST_ENTRIES);

    let over_100: Vec<VenueListingKey> = (0..=MAX_WATCH_LIST_ENTRIES)
        .map(|i| cat::listing_key(&route, &format!("SYM{i}USDT")))
        .collect();
    let over_json = serde_json::json!({ "entries": over_100 }).to_string();
    assert!(
        serde_json::from_str::<WatchListConfig>(&over_json).is_err(),
        "101 entries must be rejected"
    );
}

#[test]
fn waiting_state_when_no_venue_loaded_transitions_to_ready_on_load() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::default(),
        move |rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new(rt.clone()));
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    assert_contains_text(harness.window(), "This market has not been loaded yet");

    let rig = rig_slot.lock().clone().expect("rig");
    let btc = binance_entry(&rig.binance_route, "BTC", "USDT", "BTCUSDT");
    rig.load_binance(vec![btc]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts().iter().any(|t| t.contains("24h Change"))
    });
    assert_contains_text(harness.window(), "No data");
    assert_no_visible_text_overlap(harness.window());
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn add_via_picker_live_updates_monotonic_rejection_coloring_and_duplicate_guard() {
    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig::default(),
        move |rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new(rt.clone()));
            let btc = binance_entry(&rig.binance_route, "BTC", "USDT", "BTCUSDT");
            let eth = binance_entry(&rig.binance_route, "ETH", "USDT", "ETHUSDT");
            let btc_key = btc.listing.key.clone();
            rig.set_fetch_ok(
                btc_key,
                native_ticker(Some(10), "60000", "65000", Some("1250"), Some("81250000")),
            );
            rig.load_binance(vec![btc, eth]);
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    let rig = rig_slot.lock().clone().expect("rig");
    let btc_key = cat::listing_key(&rig.binance_route, "BTCUSDT");

    harness.spy.queue_picker_selection(InstrumentSelection {
        listing: btc_key.clone(),
    });
    harness.click_a11y(accesskit::Role::Button, "Add instrument");

    let requests = harness.spy.picker_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].capability.required_capability,
        CapabilityId::Tickers
    );

    let saved = decode_saved_watch_list_config(&harness);
    assert_eq!(saved.entries, vec![btc_key.clone()]);

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("65,000"))
    });
    assert_contains_text(harness.window(), "BTC/USDT");
    assert_contains_text(harness.window(), "+5,000");
    assert_contains_text(harness.window(), "+8.33%");
    assert_contains_text(harness.window(), "1.25K BTC");
    assert_contains_text(harness.window(), "81.25M USDT");

    let theme = harness.host.current_theme(&harness.headless.app.reactive);
    let up_node = find_node_by_text(harness.window(), "65,000").expect("up price node");
    let up_color = harness
        .window()
        .texts
        .get(up_node.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("up price style");
    assert_eq!(up_color, theme.palette.market_up);

    rig.push_ticker(
        &btc_key,
        native_ticker(Some(20), "60000", "66000", Some("1500"), Some("99000000")),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("66,000"))
    });

    rig.push_ticker(
        &btc_key,
        native_ticker(Some(15), "60000", "42000", Some("100"), Some("4200000")),
    );
    harness.pump_frames(10, 16.6);
    assert_not_contains_text(harness.window(), "42,000");
    assert_contains_text(harness.window(), "66,000");

    rig.push_ticker(
        &btc_key,
        native_ticker(Some(25), "60000", "58000", Some("2000"), Some("116000000")),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("58,000"))
    });
    assert_contains_text(harness.window(), "-2,000");
    assert_contains_text(harness.window(), "-3.33%");

    let down_node = find_node_by_text(harness.window(), "58,000").expect("down price node");
    let down_color = harness
        .window()
        .texts
        .get(down_node.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("down price style");
    assert_eq!(down_color, theme.palette.market_down);

    rig.push_ticker(
        &btc_key,
        native_ticker(Some(30), "60000", "60000", Some("2100"), Some("126000000")),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("60,000"))
    });
    let flat_node = find_node_by_text(harness.window(), "60,000").expect("flat price node");
    let flat_color = harness
        .window()
        .texts
        .get(flat_node.id)
        .and_then(|c| c.style_override.as_ref())
        .map(|s| s.color)
        .expect("flat price style");
    assert_eq!(flat_color, theme.palette.text_primary);

    harness.spy.queue_picker_selection(InstrumentSelection {
        listing: btc_key.clone(),
    });
    harness.click_a11y(accesskit::Role::Button, "Add instrument");
    assert_contains_text(
        harness.window(),
        "The instrument is already in the watch list",
    );
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "already in the watch list",
    );

    assert_no_visible_text_overlap(harness.window());
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn capacity_limit_at_100_entries_and_virtual_scroll() {
    let binance_route = VenueRoute::new(
        VenueId::Binance,
        VenueScopeId::new("spot").expect("spot scope"),
    );
    let all_entries: Vec<CatalogEntry> = (0..=MAX_WATCH_LIST_ENTRIES)
        .map(|i| {
            let sym = format!("T{i}USDT");
            binance_entry(&binance_route, "BTC", "USDT", &sym)
        })
        .collect();
    let initial_keys: Vec<VenueListingKey> = all_entries[..MAX_WATCH_LIST_ENTRIES]
        .iter()
        .map(|e| e.listing.key.clone())
        .collect();
    let extra_key = all_entries[MAX_WATCH_LIST_ENTRIES].listing.key.clone();

    let entries_for_setup = all_entries.clone();
    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig {
            entries: initial_keys,
        },
        move |rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new(rt.clone()));
            for (idx, entry) in entries_for_setup.iter().enumerate() {
                let price = format!("{}", 100 + idx);
                rig.set_fetch_ok(
                    entry.listing.key.clone(),
                    native_ticker(Some(1), "100", &price, Some("50"), Some("5000")),
                );
            }
            rig.load_binance(entries_for_setup);
            services.insert(Arc::clone(&rig.connector));
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("100 USDT"))
    });

    assert_has_a11y_role(harness.window(), accesskit::Role::Grid, "data grid");
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 0");

    harness.wheel_px(640.0, 400.0, 0.0, -300.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_not_blank(&harness.readback());

    harness
        .spy
        .queue_picker_selection(InstrumentSelection { listing: extra_key });
    harness.click_a11y(accesskit::Role::Button, "Add instrument");
    assert_contains_text(
        harness.window(),
        "The watch list already follows 100 instruments",
    );

    let dismiss = harness
        .dom_nodes()
        .into_iter()
        .find(|n| {
            n.visible
                && n.a11y_role == Some(accesskit::Role::Button)
                && n.a11y_label.as_deref() == Some("Close")
        })
        .expect("dismiss close button");
    harness.click(
        dismiss.x + dismiss.width * 0.5,
        dismiss.y + dismiss.height * 0.5,
    );
    assert_not_contains_text(
        harness.window(),
        "The watch list already follows 100 instruments",
    );
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn dual_market_table_split_unloaded_span_notice_and_catalog_pruning() {
    let binance_route = VenueRoute::new(
        VenueId::Binance,
        VenueScopeId::new("spot").expect("spot scope"),
    );
    let longbridge_route = VenueRoute::new(
        VenueId::Longbridge,
        VenueScopeId::new("us").expect("us scope"),
    );
    let btc = binance_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = binance_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let us_eur = longbridge_entry(&longbridge_route, "EUR", "USD", "EURUSD");

    let btc_key = btc.listing.key.clone();
    let eth_key = eth.listing.key.clone();
    let us_key = us_eur.listing.key.clone();

    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_setup = btc.clone();
    let eth_setup = eth.clone();
    let us_key_setup = us_key.clone();

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig {
            entries: vec![btc_key.clone(), eth_key.clone(), us_key.clone()],
        },
        move |rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new(rt.clone()));
            rig.set_fetch_ok(
                btc_setup.listing.key.clone(),
                native_ticker(Some(1), "60000", "64000", Some("500"), Some("32000000")),
            );
            rig.set_fetch_ok(
                eth_setup.listing.key.clone(),
                native_ticker(Some(1), "3000", "3150", Some("2000"), Some("6300000")),
            );
            rig.set_fetch_ok(
                us_key_setup,
                native_ticker(Some(1), "180.00", "185.50", Some("12000"), Some("2226000")),
            );
            rig.load_binance(vec![btc_setup, eth_setup]);
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("64,000")) && texts.iter().any(|t| t.contains("3,150"))
    });

    assert_contains_text(harness.window(), "24h Change");
    assert_contains_text(harness.window(), "24h Traded Notional");
    assert_contains_text(harness.window(), "Session Change");
    assert_contains_text(harness.window(), "Session Traded Notional");
    assert_contains_text(harness.window(), "Longbridge is not loaded");
    assert_no_visible_text_overlap(harness.window());

    let rig = rig_slot.lock().clone().expect("rig");
    rig.load_longbridge(vec![us_eur]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("185.5"))
    });
    assert_contains_text(harness.window(), "EUR/USD");
    assert_contains_text(harness.window(), "Longbridge · US");
    assert_not_contains_text(harness.window(), "Longbridge is not loaded");
    assert_no_visible_text_overlap(harness.window());

    let delisted_eth = cat::with_status(eth, ListingStatus::Delisted);
    rig.load_binance(vec![btc, delisted_eth]);
    harness.bump_catalog();

    harness.pump_until(Duration::from_secs(3), |h| {
        !h.visible_texts().iter().any(|t| t.contains("ETH/USDT"))
    });
    assert_contains_text(harness.window(), "BTC/USDT");
    assert_contains_text(harness.window(), "EUR/USD");
    let saved = decode_saved_watch_list_config(&harness);
    assert_eq!(saved.entries, vec![btc_key, us_key]);

    assert_no_visible_text_overlap(harness.window());
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn per_row_error_isolation_retry_and_remove() {
    let binance_route = VenueRoute::new(
        VenueId::Binance,
        VenueScopeId::new("spot").expect("spot scope"),
    );
    let btc = binance_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = binance_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let btc_key = btc.listing.key.clone();
    let eth_key = eth.listing.key.clone();

    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_setup = btc.clone();
    let eth_setup = eth.clone();

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig {
            entries: vec![btc_key.clone(), eth_key.clone()],
        },
        move |rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new(rt.clone()));
            rig.set_fetch_ok(
                btc_setup.listing.key.clone(),
                native_ticker(Some(1), "60000", "65000", Some("1000"), Some("65000000")),
            );
            rig.set_fetch_ok(
                eth_setup.listing.key.clone(),
                native_ticker(Some(1), "3000", "3200", Some("5000"), Some("16000000")),
            );
            rig.load_binance(vec![btc_setup, eth_setup]);
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65,000")) && texts.iter().any(|t| t.contains("3,200"))
    });

    let rig = rig_slot.lock().clone().expect("rig");
    let sub_before = rig.subscribe_count(&eth_key);
    rig.push_error(&eth_key, MarketParticipantError::ServiceClosed);

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Ticker unavailable"))
    });
    assert_contains_text(harness.window(), "3,200");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry ETH/USDT");

    rig.push_ticker(
        &btc_key,
        native_ticker(Some(2), "60000", "67500", Some("1100"), Some("74250000")),
    );
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("67,500"))
    });

    rig.clear_subscribe_err(&eth_key);
    rig.set_fetch_ok(
        eth_key.clone(),
        native_ticker(Some(5), "3000", "3450", Some("5200"), Some("17940000")),
    );
    harness.click_a11y(accesskit::Role::Button, "Retry ETH/USDT");

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("3,450"))
            && !texts.iter().any(|t| t.contains("Ticker unavailable"))
    });
    assert!(rig.subscribe_count(&eth_key) > sub_before);

    harness.click_a11y(accesskit::Role::Button, "Remove ETH/USDT");
    assert_not_contains_text(harness.window(), "ETH/USDT");
    assert_contains_text(harness.window(), "BTC/USDT");
    let saved = decode_saved_watch_list_config(&harness);
    assert_eq!(saved.entries, vec![btc_key]);

    assert_no_visible_text_overlap(harness.window());
    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn follow_group_1_publish_and_highlight_end_to_end() {
    let binance_route = VenueRoute::new(
        VenueId::Binance,
        VenueScopeId::new("spot").expect("spot scope"),
    );
    let btc = binance_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let eth = binance_entry(&binance_route, "ETH", "USDT", "ETHUSDT");
    let sol = binance_entry(&binance_route, "SOL", "USDT", "SOLUSDT");
    let btc_key = btc.listing.key.clone();
    let eth_key = eth.listing.key.clone();
    let sol_key = sol.listing.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchListWidget>()
        .expect("register watch_list");
    registry
        .register_widget::<FollowSpyWidget>()
        .expect("register follow spy");

    let watch_pane_id = PaneId::generate();
    let spy_pane_id = PaneId::generate();
    let group_1 = FollowGroup::new(1).expect("follow group 1");
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchListConfig {
        entries: vec![btc_key.clone(), eth_key.clone()],
    })
    .expect("encode watch_list config");
    let spy_cfg = VersionedWidgetConfig::encode(&FollowSpyConfig).expect("encode spy config");

    let ws_id = WorkspaceId::generate();
    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_id.clone()),
        entries: vec![WorkspaceEntry {
            id: ws_id,
            name: SmolStr::new_static("Follow Workspace"),
            layout: WorkspaceLayout::Split {
                orientation: SplitOrientation::Horizontal,
                ratio: SplitRatio::new(0.75).expect("split ratio"),
                head: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: watch_pane_id.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watch_list"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
                tail: Box::new(WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: spy_pane_id,
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.test_follow_spy"),
                            config: Some(spy_cfg),
                        },
                        follow_group: Some(group_1),
                    },
                }),
            },
        }],
    };

    let spy_shared = Arc::new(FollowSpyShared::new());
    let spy_for_setup = Arc::clone(&spy_shared);
    let btc_setup = btc.clone();
    let eth_setup = eth.clone();

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new(rt.clone()));
            rig.set_fetch_ok(
                btc_setup.listing.key.clone(),
                native_ticker(Some(1), "60000", "65000", Some("1000"), Some("65000000")),
            );
            rig.set_fetch_ok(
                eth_setup.listing.key.clone(),
                native_ticker(Some(1), "3000", "3200", Some("4000"), Some("12800000")),
            );
            rig.load_binance(vec![btc_setup, eth_setup, sol]);
            services.insert(Arc::clone(&rig.connector));
            services.insert(spy_for_setup);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65,000")) && texts.iter().any(|t| t.contains("3,200"))
    });
    harness.pump_until_idle(120);

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&watch_pane_id)
        .expect("watch pane container");
    let pane_rect = harness.rect_of(pane_node);
    let before_click = harness.readback();

    harness.click_text("BTC/USDT");
    harness.pump_frames(2, 16.6);

    assert_eq!(
        harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(group_1),
        Some(&InstrumentSelection {
            listing: btc_key.clone(),
        })
    );
    assert_eq!(
        spy_shared.received.lock().as_slice(),
        &[InstrumentSelection {
            listing: btc_key.clone(),
        }]
    );

    let after_btc_click = harness.readback();
    assert_region_changed(&before_click, &after_btc_click, pane_rect, 0.001);

    *spy_shared.outbound.lock() = Some(InstrumentSelection {
        listing: eth_key.clone(),
    });
    harness.pump_frames(3, 16.6);
    assert_eq!(
        harness
            .manager
            .stage()
            .follow_hub()
            .current_selection(group_1),
        Some(&InstrumentSelection {
            listing: eth_key.clone(),
        })
    );
    let after_eth_follow = harness.readback();
    assert_region_changed(&after_btc_click, &after_eth_follow, pane_rect, 0.001);

    let outcome_unlisted = {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        harness
            .manager
            .stage_mut()
            .with_pane_widget(
                &watch_pane_id,
                window,
                reactive,
                &harness.host,
                |any, ctx| {
                    let widget = any
                        .downcast_mut::<WatchListWidget>()
                        .expect("watch list widget");
                    widget.on_follow_instrument(&InstrumentSelection { listing: sol_key }, ctx)
                },
            )
            .expect("with_pane_widget")
    };
    assert_eq!(outcome_unlisted, FollowOutcome::Ignored);

    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn workspace_switch_warm_cache_and_standard_ui_a11y_gates() {
    let binance_route = VenueRoute::new(
        VenueId::Binance,
        VenueScopeId::new("spot").expect("spot scope"),
    );
    let longbridge_route = VenueRoute::new(
        VenueId::Longbridge,
        VenueScopeId::new("us").expect("us scope"),
    );
    let btc = binance_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let us_eur = longbridge_entry(&longbridge_route, "EUR", "USD", "EURUSD");
    let btc_key = btc.listing.key.clone();
    let us_key = us_eur.listing.key.clone();

    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<WatchListWidget>()
        .expect("register watch_list");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&WatchListConfig {
        entries: vec![btc_key.clone(), us_key.clone()],
    })
    .expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Markets"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.watch_list"),
                            config: Some(encoded_cfg),
                        },
                        follow_group: None,
                    },
                },
            },
            WorkspaceEntry {
                id: ws_b.clone(),
                name: SmolStr::new_static("Blank"),
                layout: WorkspaceLayout::single_empty_pane(),
            },
        ],
    };

    let rig_slot: Arc<Mutex<Option<Arc<FakeMarketRig>>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let btc_setup = btc.clone();
    let us_setup = us_eur.clone();

    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, _host| {
            let rig = Arc::new(FakeMarketRig::new(rt.clone()));
            rig.set_fetch_ok(
                btc_setup.listing.key.clone(),
                native_ticker(Some(1), "60000", "65000", Some("1200"), Some("78000000")),
            );
            rig.set_fetch_ok(
                us_setup.listing.key.clone(),
                native_ticker(Some(1), "180.00", "185.50", Some("9500"), Some("1762250")),
            );
            rig.load_binance(vec![btc_setup]);
            rig.load_longbridge(vec![us_setup]);
            services.insert(Arc::clone(&rig.connector));
            *rig_init.lock() = Some(rig);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("65,000")) && texts.iter().any(|t| t.contains("185.5"))
    });

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws_b,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "65,000");

    let rig = rig_slot.lock().clone().expect("rig");
    rig.set_fetch_err(btc_key.clone(), MarketParticipantError::ServiceClosed);
    rig.set_fetch_err(us_key.clone(), MarketParticipantError::ServiceClosed);

    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        assert!(harness.manager.switch_workspace(
            &ws_a,
            window,
            reactive,
            &harness.registry,
            &harness.host,
        ));
    }
    harness.pump_frame(16.6);

    assert_contains_text(harness.window(), "65,000");
    assert_contains_text(harness.window(), "185.5");

    rig.set_fetch_ok(
        btc_key,
        native_ticker(Some(2), "60000", "65000", Some("1200"), Some("78000000")),
    );
    rig.set_fetch_ok(
        us_key,
        native_ticker(Some(2), "180.00", "185.50", Some("9500"), Some("1762250")),
    );
    harness.pump_until_idle(120);

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "24h 涨跌额");
    assert_contains_text(harness.window(), "当日涨跌额");
    harness.set_language(LanguageCode::En);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));

    harness.run_standard_ui_gates();

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let img = harness.readback();
    assert_region_non_uniform(&img, pane_rect);

    assert_has_a11y_role(harness.window(), accesskit::Role::Grid, "data grid");
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 0");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Add instrument");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Remove BTC/USDT");

    let outcome = harness.pump_until_idle(120);
    assert!(outcome.idle);
}

#[test]
fn first_ws_ticker_wins_race_over_failing_fetch_and_respects_reduce_motion() {
    let binance_route = VenueRoute::new(
        VenueId::Binance,
        VenueScopeId::new("spot").expect("spot scope"),
    );
    let btc = binance_entry(&binance_route, "BTC", "USDT", "BTCUSDT");
    let btc_key = btc.listing.key.clone();
    let btc_setup = btc.clone();
    let btc_key_sub = btc_key.clone();

    let ws_tx_slot: Arc<Mutex<Option<EventSender>>> = Arc::new(Mutex::new(None));
    let ws_tx_init = Arc::clone(&ws_tx_slot);

    let mut harness = WidgetTestHarness::for_widget::<WatchListWidget>(
        WatchListConfig {
            entries: vec![btc_key.clone()],
        },
        move |rt, services, _host| {
            let snapshot = Arc::new(MarketParticipantNetworkSnapshot::default());
            let notification = ConfigNotification::new(snapshot);
            let catalog = Arc::new(Catalog::new());
            let binance = Arc::new(FakeMarketAdapter::new(VenueId::Binance));

            binance.on_execute(move |_route, _req| Err(MarketParticipantError::ServiceClosed));

            let key_for_sub = btc_key_sub.clone();
            let tx_store = Arc::clone(&ws_tx_init);
            binance.on_subscribe(move |_route, req| match req {
                ProtocolRequest::SubscribeTicker(query) => {
                    let (tx, handle) = subscription_channel();
                    if query.listing == key_for_sub {
                        let _ = tx.send(Ok(ProtocolEvent::Ticker(NativeListing::new(
                            query.listing,
                            native_ticker(
                                Some(50),
                                "60000",
                                "68000",
                                Some("900"),
                                Some("61200000"),
                            ),
                        ))));
                        *tx_store.lock() = Some(tx);
                    }
                    Ok(handle)
                }
                _ => Err(MarketParticipantError::ServiceClosed),
            });

            let connector = Arc::new(
                MarketParticipantsConnector::new_with_fake_adapters(
                    MarketParticipantsConnectorInput::new(
                        Arc::new(TransportHub::new(TransportPolicy::default())),
                        notification,
                    )
                    .with_runtime(rt.clone()),
                    catalog,
                    vec![binance],
                )
                .expect("connector"),
            );
            connector
                .load_fixture(
                    &definitions(&[VenueId::Binance]),
                    &[],
                    &[(binance_route, vec![btc_setup])],
                )
                .expect("load binance");
            services.insert(connector);
        },
    );

    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("68,000"))
    });
    assert_not_contains_text(harness.window(), "Ticker unavailable");

    harness.set_reduce_motion(true);
    if let Some(tx) = ws_tx_slot.lock().as_ref() {
        let _ = tx.send(Ok(ProtocolEvent::Ticker(NativeListing::new(
            btc_key,
            native_ticker(Some(51), "60000", "69000", Some("950"), Some("65550000")),
        ))));
    }
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("69,000"))
    });
    let outcome = harness.pump_until_idle(10);
    assert!(outcome.idle);
}

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{
    download::BoxFuture,
    error::LocalizedError as _,
    stream::{DataStream, StreamState},
    time::UnixMillis,
};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CryptoEtfSnapshot, EconomicCalendarSnapshot, FearAndGreedSnapshot, MarketIndexQuote,
        MarketIndicesCatalog, NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea,
        ShippingPosition, ShippingShip, ShippingUpdate, WalletChain, WalletSelection,
        WalletTransfer, XFeedEvent, XPostsBatch, XSelection, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::UtcOffset;
use tokio::sync::watch;
use ui::{
    event::{InputKind, KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{CornerRadii, LogicalSize, px},
    theme::Theme,
};
use widget::{
    contract::Widget,
    descriptor::{InstrumentRole, WidgetCategory},
    headless::{
        assertions::{
            assert_contained_within, assert_contains_text, assert_has_a11y_role,
            assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
            assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
            find_node_by_a11y, find_node_by_text,
        },
        harness::WidgetHarness,
    },
    persistence::{
        PaneContentSpec, PaneId, PaneSpec, VersionedWidgetConfig, WORKSPACES_SCHEMA_VERSION,
        WidgetConfig, WidgetConfigSchemaVersion, WorkspaceEntry, WorkspaceId, WorkspaceLayout,
        WorkspacesDocument, decode_or_default,
    },
    registry::WidgetRegistry,
};
use widget_shipping_chokepoints::{
    config::ShippingChokepointsConfig,
    map::build_vessels_mesh,
    model::{
        ATTRIBUTION_URL, Camera, ChokepointError, GRID_COLS, GRID_ROWS, HIT_RADIUS_PX,
        ITU_MID_FLAGS, LAND_TIERS, MAX_ZOOM, MIN_ZOOM, Projection, STALE_AFTER, Vessel,
        VesselDetails, VesselStore, flag_for_mid, format_timestamp, hit_test, land_tier,
        mercator_bounds, project, strip_paragraph_markup,
    },
    palette::MapPalette,
    scene::{MapScene, SceneError, map_scene},
    ship::{SHIP_TYPE_COUNT, SHIP_TYPES, ShipType, ShipTypeFilter, ship_colors},
    widget::ShippingChokepointsWidget,
};

const UPDATED_AT_MS: i64 = 1_700_000_000_000;
const STATIC_UPDATED_AT_MS: i64 = 1_699_996_400_000;
const TEST_USER_ID: &str = "00000000-0000-0000-0000-000000000001";

fn unix_ms(raw: i64) -> UnixMillis {
    UnixMillis::new(raw).expect("valid unix millis")
}

struct TestDataSource {
    hub: InMemoryKytrixHub,
    subscribe_error: Mutex<Option<KytrixError>>,
}

impl TestDataSource {
    fn new(subscribe_error: Option<KytrixError>) -> Self {
        Self {
            hub: InMemoryKytrixHub::new(),
            subscribe_error: Mutex::new(subscribe_error),
        }
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        *self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn push_chokepoint(&self, update: ShippingUpdate) {
        let state = self.hub.state.read();
        for producer in &state.shipping_producers {
            if !producer.is_closed() {
                producer.set_state(StreamState::Live);
                let _ = producer.try_push(update.clone());
            }
        }
    }

    fn mark_gap_all(&self) {
        let state = self.hub.state.read();
        for producer in &state.shipping_producers {
            if !producer.is_closed() {
                producer.mark_gap();
            }
        }
    }

    fn push_entitlement(&self, revision: u64, enabled: bool) {
        self.hub.set_entitlements(Some(SessionEntitlements {
            revision,
            plan: PlanCode::Pro,
            features: PlanFeatures {
                shipping_chokepoints: enabled,
                ..PlanFeatures::default()
            },
            next_change_at: None,
        }));
    }

    fn producer_count(&self) -> usize {
        self.hub.state.read().shipping_producers.len()
    }
}

impl KytrixDataSource for TestDataSource {
    fn account_portal_url(&self) -> &str {
        self.hub.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.hub.subscribe_entitlements()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        self.hub.subscribe_crypto_etf()
    }

    fn subscribe_market_indices_catalog(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndicesCatalog>, KytrixError>> {
        self.hub.subscribe_market_indices_catalog()
    }

    fn subscribe_economic_calendar(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<EconomicCalendarSnapshot>, KytrixError>> {
        self.hub.subscribe_economic_calendar()
    }

    fn subscribe_fear_and_greed(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<FearAndGreedSnapshot>, KytrixError>> {
        self.hub.subscribe_fear_and_greed()
    }

    fn subscribe_pentagon_pizza_index(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<PentagonPizzaIndexSnapshot>, KytrixError>> {
        self.hub.subscribe_pentagon_pizza_index()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsEvent>, KytrixError>> {
        self.hub.subscribe_news()
    }

    fn subscribe_market_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<MarketIndexQuote>, KytrixError>> {
        self.hub.subscribe_market_indices(codes)
    }

    fn subscribe_shipping_chokepoint(
        &self,
        area: ShippingArea,
    ) -> BoxFuture<'_, Result<DataStream<ShippingUpdate>, KytrixError>> {
        let injected = self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(error) = injected {
            return Box::pin(async move { Err(error) });
        }
        self.hub.subscribe_shipping_chokepoint(area)
    }

    fn wallet_selections(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<Vec<WalletSelection>, KytrixError>> {
        self.hub.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.hub.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<Vec<WalletSelection>>> {
        self.hub.remove_wallet_selection(chain, address)
    }

    fn subscribe_wallet_transfers(
        &self,
        chain: WalletChain,
    ) -> BoxFuture<'_, Result<DataStream<WalletTransfer>, KytrixError>> {
        self.hub.subscribe_wallet_transfers(chain)
    }

    fn search_x_users(
        &self,
        query: SmolStr,
    ) -> BoxFuture<'_, Result<Vec<XUserProfile>, KytrixError>> {
        self.hub.search_x_users(query)
    }

    fn x_selections(&self) -> BoxFuture<'_, Result<Vec<XSelection>, KytrixError>> {
        self.hub.x_selections()
    }

    fn add_x_selection(&self, x_user_id: u64) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.add_x_selection(x_user_id)
    }

    fn remove_x_selection(
        &self,
        x_user_id: u64,
    ) -> BoxFuture<'_, MutationOutcome<Vec<XSelection>>> {
        self.hub.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(
        &self,
        x_user_id: Option<u64>,
        limit: Option<u16>,
    ) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.hub.fetch_x_posts(x_user_id, limit)
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XFeedEvent>, KytrixError>> {
        self.hub.subscribe_x()
    }
}

struct TestRig {
    source: Arc<TestDataSource>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        self.source.set_subscribe_error(error);
    }

    fn push_chokepoint(&self, update: ShippingUpdate) {
        self.source.push_chokepoint(update);
    }

    fn mark_gap_all(&self) {
        self.source.mark_gap_all();
    }

    fn push_entitlement(&self, revision: u64, enabled: bool) {
        self.source.push_entitlement(revision, enabled);
    }

    fn producer_count(&self) -> usize {
        self.source.producer_count()
    }

    fn account_portal_url(&self) -> &str {
        self.source.account_portal_url()
    }
}

fn make_ship(
    mmsi: u32,
    name: &str,
    ship_type: u8,
    flag: Option<&str>,
    destination: &str,
) -> ShippingShip {
    ShippingShip {
        mmsi,
        imo: Some(9_074_729),
        callsign: Some(SmolStr::new_static("A8AB2")),
        name: SmolStr::new(name),
        destination: Some(SmolStr::new(destination)),
        ship_type,
        flag: flag.map(SmolStr::new),
        length_m: Some(150),
        width_m: Some(32),
        static_updated_at_ms: unix_ms(STATIC_UPDATED_AT_MS),
    }
}

fn make_position(mmsi: u32, lat_deg: f32, lon_deg: f32, heading: Option<u16>) -> ShippingPosition {
    ShippingPosition {
        mmsi,
        lat_microdeg: (lat_deg * 1_000_000.0) as i32,
        lon_microdeg: (lon_deg * 1_000_000.0) as i32,
        heading,
        updated_at_ms: unix_ms(UPDATED_AT_MS),
    }
}

fn make_keyframe(
    epoch: u64,
    seq: u64,
    ships: Vec<ShippingShip>,
    positions: Vec<ShippingPosition>,
) -> ShippingUpdate {
    ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch,
        keyframe: true,
        seq,
        base_seq: 0,
        ships,
        positions,
        removed: Vec::new(),
        timestamp_ms: unix_ms(UPDATED_AT_MS),
    }
}

fn make_delta(
    epoch: u64,
    base_seq: u64,
    seq: u64,
    ships: Vec<ShippingShip>,
    positions: Vec<ShippingPosition>,
    removed: Vec<u32>,
) -> ShippingUpdate {
    ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch,
        keyframe: false,
        seq,
        base_seq,
        ships,
        positions,
        removed,
        timestamp_ms: unix_ms(UPDATED_AT_MS + 10_000),
    }
}

fn sample_keyframe(epoch: u64, seq: u64) -> ShippingUpdate {
    make_keyframe(
        epoch,
        seq,
        vec![
            make_ship(636_000_001, "SEA JEWEL", 80, None, "FUJAIRAH"),
            make_ship(470_000_002, "GULF CARRIER", 70, Some("AE"), "JEBEL ALI"),
            make_ship(422_000_003, "HORMUZ ANCHOR", 30, None, "BANDAR ABBAS"),
        ],
        vec![
            make_position(636_000_001, 26.35, 56.25, Some(87)),
            make_position(470_000_002, 25.55, 55.10, Some(180)),
            make_position(422_000_003, 26.85, 54.60, None),
        ],
    )
}

fn spawn_widget_harness(
    config: ShippingChokepointsConfig,
    subscribe_error: Option<KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let source = Arc::new(TestDataSource::new(subscribe_error));
    let source_for_host: Arc<dyn KytrixDataSource> =
        Arc::clone(&source) as Arc<dyn KytrixDataSource>;
    let user_id = SmolStr::new_static(TEST_USER_ID);
    let user_id_for_host = user_id.clone();
    let harness = WidgetHarness::for_widget::<ShippingChokepointsWidget>(
        i18n_locales::catalog::embedded(),
        config,
        move |_rt, services, host| {
            services.insert::<dyn KytrixDataSource>(source_for_host);
            if signed_in {
                host.account.set(Some(user_id_for_host));
            }
        },
    );
    (harness, TestRig { source, user_id })
}

fn a11y_value_of(
    window: &ui::app::Window,
    role: accesskit::Role,
    label_needle: &str,
) -> Option<SmolStr> {
    find_node_by_a11y(window, role, label_needle)?
        .a11y_value
        .map(SmolStr::from)
}

fn wait_for_keyframe_delivery(
    harness: &mut WidgetHarness,
    rig: &TestRig,
    frame: &ShippingUpdate,
    expected_count: &str,
) {
    harness.pump_until(Duration::from_secs(5), |h| {
        rig.push_chokepoint(frame.clone());
        a11y_value_of(h.window(), accesskit::Role::Status, "Vessel count").as_deref()
            == Some(expected_count)
    });
}

#[test]
fn binary_map_model_ships_mid_flags_config_and_geometry_invariants() {
    assert_eq!(
        ShippingChokepointsWidget::DESCRIPTOR.id.as_str(),
        "kytrix.shipping_chokepoints"
    );
    assert_eq!(
        ShippingChokepointsWidget::DESCRIPTOR.display_name_key,
        "widget.names.shipping_chokepoints"
    );
    assert_eq!(
        ShippingChokepointsWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.shipping_chokepoints")
    );
    assert_eq!(
        ShippingChokepointsWidget::DESCRIPTOR.category,
        WidgetCategory::Intelligence
    );
    assert_eq!(
        ShippingChokepointsWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );

    assert_eq!(
        ShippingChokepointsConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );
    let encoded_default = VersionedWidgetConfig::encode(&ShippingChokepointsConfig::default())
        .expect("encode default");
    assert_eq!(
        encoded_default.schema_version,
        WidgetConfigSchemaVersion::V1
    );
    assert_eq!(
        decode_or_default::<ShippingChokepointsConfig>(Some(encoded_default)),
        ShippingChokepointsConfig::default()
    );

    let tanker_cfg = ShippingChokepointsConfig::from_filter(ShipTypeFilter::Only(ShipType::Tanker));
    let encoded_tanker = VersionedWidgetConfig::encode(&tanker_cfg).expect("encode tanker");
    let decoded_tanker: ShippingChokepointsConfig = decode_or_default(Some(encoded_tanker));
    assert_eq!(decoded_tanker, tanker_cfg);
    assert_eq!(
        decoded_tanker.validated_filter(),
        ShipTypeFilter::Only(ShipType::Tanker)
    );

    let invalid_filter_cfg = ShippingChokepointsConfig {
        ship_type_filter: Some(SmolStr::new_static("unknown_bogus_type")),
    };
    assert_eq!(invalid_filter_cfg.validated_filter(), ShipTypeFilter::All);

    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"corrupt"}"#,
    )
    .expect("envelope parse");
    assert_eq!(
        decode_or_default::<ShippingChokepointsConfig>(Some(malformed)),
        ShippingChokepointsConfig::default()
    );

    let scene = map_scene().expect("embedded hormuz_map.bin parses");
    let counts: Vec<usize> = scene
        .land
        .iter()
        .map(|layer| layer.triangles.len() + layer.wide.len())
        .collect();
    assert_eq!(counts.len(), LAND_TIERS);
    for pair in counts.windows(2) {
        assert!(pair[0] > pair[1], "LOD tiers must decrease: {counts:?}");
    }
    assert_eq!(scene.borders.cells.len(), (GRID_COLS * GRID_ROWS) as usize);
    assert_eq!(scene.roads.cells.len(), (GRID_COLS * GRID_ROWS) as usize);
    assert!(!scene.borders.pieces.is_empty());
    assert!(!scene.roads.pieces.is_empty());

    assert_eq!(
        MapScene::parse(b"NOPE").err(),
        Some(SceneError::InvalidMagic)
    );
    assert_eq!(MapScene::parse(b"KHL").err(), Some(SceneError::Truncated));
    let mut bad_ver = vec![0u8; 36];
    bad_ver[..4].copy_from_slice(b"KHL2");
    bad_ver[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        MapScene::parse(&bad_ver).err(),
        Some(SceneError::UnsupportedVersion)
    );

    assert_eq!(land_tier(1000.0), 3);
    assert_eq!(land_tier(500.0), 2);
    assert_eq!(land_tier(300.0), 1);
    assert_eq!(land_tier(100.0), 0);

    assert_eq!(SHIP_TYPE_COUNT, 20);
    for (idx, ship_type) in SHIP_TYPES.iter().enumerate() {
        assert_eq!(ship_type.index(), idx);
        assert_eq!(ShipType::from_key(ship_type.key()), Some(*ship_type));
        assert_eq!(
            ShipTypeFilter::from_option_index(ShipTypeFilter::Only(*ship_type).option_index()),
            Some(ShipTypeFilter::Only(*ship_type))
        );
    }
    assert_eq!(ShipType::from_code(80), ShipType::Tanker);
    assert_eq!(ShipType::from_code(70), ShipType::Cargo);
    assert_eq!(ShipType::from_code(60), ShipType::Passenger);
    assert_eq!(ShipType::from_code(30), ShipType::Fishing);
    assert_eq!(ShipType::from_code(0), ShipType::Unknown);
    assert_eq!(ShipType::from_code(99), ShipType::Other);

    let colors = ship_colors();
    for i in 0..SHIP_TYPE_COUNT {
        for j in (i + 1)..SHIP_TYPE_COUNT {
            assert_ne!(colors[i], colors[j]);
        }
    }

    assert_eq!(ITU_MID_FLAGS.len(), 130);
    for pair in ITU_MID_FLAGS.windows(2) {
        assert!(pair[0].0 < pair[1].0);
    }
    assert_eq!(flag_for_mid(422), Some("IR"));
    assert_eq!(flag_for_mid(461), Some("OM"));
    assert_eq!(flag_for_mid(470), Some("AE"));
    assert_eq!(flag_for_mid(636), Some("LR"));
    assert_eq!(flag_for_mid(351), Some("PA"));
    assert_eq!(flag_for_mid(0), None);
    assert_eq!(flag_for_mid(999), None);
    assert_eq!(STALE_AFTER, Duration::from_secs(300));
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in</p>"),
        "Sign in"
    );

    let zoomed_high = Camera {
        center: project(56.0, 26.0),
        zoom: 9.0,
    }
    .clamped([800.0, 600.0]);
    assert_eq!(zoomed_high.zoom, MAX_ZOOM);
    let zoomed_low = Camera {
        center: project(56.0, 26.0),
        zoom: 0.2,
    }
    .clamped([800.0, 600.0]);
    assert_eq!(zoomed_low.zoom, MIN_ZOOM);

    assert_eq!(
        hit_test(&[(1, [10.0, 10.0]), (2, [12.0, 10.0])], [12.1, 10.0]),
        Some(2)
    );
    assert_eq!(hit_test(&[(1, [HIT_RADIUS_PX, 0.0])], [0.0, 0.0]), None);
    assert_eq!(
        hit_test(&[(1, [HIT_RADIUS_PX - 0.1, 0.0])], [0.0, 0.0]),
        Some(1)
    );

    let proj = Projection::new(Camera::default(), [800.0, 600.0]);
    let palette = MapPalette::resolve(&Theme::dark());
    let moving = Vessel {
        mmsi: 1,
        ship_type: ShipType::Tanker,
        position: project(56.25, 26.35),
        heading: Some(45),
    };
    let unknown_type = Vessel {
        mmsi: 3,
        ship_type: ShipType::Unknown,
        position: project(56.10, 26.10),
        heading: Some(45),
    };
    let stationary = Vessel {
        mmsi: 2,
        ship_type: ShipType::Fishing,
        position: project(55.50, 25.80),
        heading: None,
    };
    assert!(moving.is_directional());
    assert!(!unknown_type.is_directional());
    assert!(!stationary.is_directional());
    let moving_mesh = build_vessels_mesh(&[moving], proj, &palette);
    assert_eq!(moving_mesh.indices.len(), 3);
    let hex_mesh = build_vessels_mesh(&[stationary], proj, &palette);
    assert_eq!(hex_mesh.indices.len(), 18);

    let mut store = VesselStore::new();
    let ship_1 = ShippingShip {
        mmsi: 636_000_001,
        imo: Some(100),
        callsign: Some(SmolStr::new_static("CALL1")),
        name: SmolStr::new_static("VESSEL ONE"),
        destination: Some(SmolStr::new_static("PORT")),
        ship_type: 80,
        flag: None,
        length_m: Some(150),
        width_m: Some(20),
        static_updated_at_ms: unix_ms(STATIC_UPDATED_AT_MS),
    };
    let ship_2 = ShippingShip {
        mmsi: 470_000_002,
        imo: None,
        callsign: None,
        name: SmolStr::new_static("VESSEL TWO"),
        destination: None,
        ship_type: 70,
        flag: Some(SmolStr::new_static("SG")),
        length_m: Some(200),
        width_m: Some(32),
        static_updated_at_ms: unix_ms(STATIC_UPDATED_AT_MS),
    };
    let pos_1 = ShippingPosition {
        mmsi: 636_000_001,
        lat_microdeg: 26_350_000,
        lon_microdeg: 56_250_000,
        heading: Some(90),
        updated_at_ms: unix_ms(UPDATED_AT_MS),
    };
    let pos_2 = ShippingPosition {
        mmsi: 470_000_002,
        lat_microdeg: 25_550_000,
        lon_microdeg: 55_100_000,
        heading: None,
        updated_at_ms: unix_ms(UPDATED_AT_MS),
    };
    let details_mid = VesselDetails::new(636_000_001, Some(&ship_1), &pos_1, UtcOffset::UTC);
    assert_eq!(details_mid.flag, Some(SmolStr::new_static("LR")));
    assert_eq!(
        details_mid.dimensions,
        Some(SmolStr::new_static("150 × 20 m"))
    );
    let details_explicit = VesselDetails::new(470_000_002, Some(&ship_2), &pos_2, UtcOffset::UTC);
    assert_eq!(details_explicit.flag, Some(SmolStr::new_static("SG")));
    let details_no_ship = VesselDetails::new(422_000_003, None, &pos_2, UtcOffset::UTC);
    assert_eq!(details_no_ship.flag, Some(SmolStr::new_static("IR")));

    store.apply(&ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 7,
        keyframe: true,
        seq: 10,
        base_seq: 0,
        ships: vec![ship_1],
        positions: vec![pos_1],
        removed: Vec::new(),
        timestamp_ms: unix_ms(UPDATED_AT_MS),
    });
    assert!(store.has_state());
    assert!(!store.has_gap());
    assert_eq!(store.vessel_count(), 1);

    store.apply(&ShippingUpdate {
        area: ShippingArea::Hormuz,
        epoch: 7,
        keyframe: false,
        seq: 12,
        base_seq: 11,
        ships: Vec::new(),
        positions: Vec::new(),
        removed: Vec::new(),
        timestamp_ms: unix_ms(UPDATED_AT_MS + 1000),
    });
    assert!(store.has_gap());
    assert!(store.has_state());
    assert_eq!(store.vessel_count(), 1);

    assert_eq!(
        format_timestamp(UPDATED_AT_MS, UtcOffset::UTC),
        Some(SmolStr::new_static("2023-11-14 22:13:20"))
    );
    assert_eq!(
        format_timestamp(UPDATED_AT_MS, UtcOffset::from_hms(8, 0, 0).expect("utc+8")),
        Some(SmolStr::new_static("2023-11-15 06:13:20"))
    );
    assert_eq!(format_timestamp(0, UtcOffset::UTC), None);
    let _ = ChokepointError::StaleSilence.code();
}

proptest! {
    #[test]
    fn prop_config_filter_camera_and_tier_boundaries(
        opt_idx in 0_usize..=SHIP_TYPE_COUNT,
        bad_key in "[a-z_]{1,16}",
        raw_zoom in 0.01_f32..20.0_f32,
        cx in -5.0_f32..5.0_f32,
        cy in -5.0_f32..5.0_f32,
        mpp_a in 0.0_f32..2000.0_f32,
        mpp_b in 0.0_f32..2000.0_f32,
    ) {
        let filter = ShipTypeFilter::from_option_index(opt_idx).expect("valid option index");
        let cfg = ShippingChokepointsConfig::from_filter(filter);
        prop_assert_eq!(cfg.validated_filter(), filter);
        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
        let decoded: ShippingChokepointsConfig = decode_or_default(Some(encoded));
        prop_assert_eq!(decoded, cfg);

        let arbitrary_cfg = ShippingChokepointsConfig {
            ship_type_filter: Some(SmolStr::new(&bad_key)),
        };
        let resolved = arbitrary_cfg.validated_filter();
        prop_assert_eq!(ShipTypeFilter::from_key(resolved.key()), Some(resolved));

        let [west, south, east, north] = mercator_bounds();
        let clamped = Camera {
            center: [cx, cy],
            zoom: raw_zoom,
        }
        .clamped([800.0, 600.0]);
        prop_assert!((MIN_ZOOM..=MAX_ZOOM).contains(&clamped.zoom));
        prop_assert!((west..=east).contains(&clamped.center[0]));
        prop_assert!((south..=north).contains(&clamped.center[1]));

        let (lo, hi) = if mpp_a <= mpp_b {
            (mpp_a, mpp_b)
        } else {
            (mpp_b, mpp_a)
        };
        prop_assert!(land_tier(lo) <= land_tier(hi));
        prop_assert!(land_tier(hi) < LAND_TIERS);
    }
}

#[test]
fn signed_out_sign_in_keyframe_delta_filter_zoom_pan_attribution_and_hover_card() {
    let (mut harness, rig) =
        spawn_widget_harness(ShippingChokepointsConfig::default(), None, false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to see the vessels in the strait.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.set_account(Some(rig.user_id.as_str()));
    let kf = sample_keyframe(1, 10);
    wait_for_keyframe_delivery(&mut harness, &rig, &kf, "3");

    assert_contains_text(harness.window(), "Vessel count");
    assert_contains_text(harness.window(), "Vessel types");
    assert_contains_text(harness.window(), "OpenStreetMap");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Region,
        "Shipping Chokepoints",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Ship type");
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Vessel count");
    assert_has_a11y_role(harness.window(), accesskit::Role::Link, "OpenStreetMap");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Reset view");
    assert_no_visible_text_overlap(harness.window());

    let theme = Theme::dark();
    let count_card = find_node_by_a11y(harness.window(), accesskit::Role::Status, "Vessel count")
        .expect("count_card");
    let count_vis = harness
        .window()
        .visual_style(count_card.id)
        .expect("count_card visual style");
    assert_eq!(count_vis.border.width, px(0.0));
    assert_eq!(count_vis.corner_radius, CornerRadii::all(theme.radius.base));
    assert_eq!(count_vis.shadow, Some(theme.palette.shadow_floating));

    let legend_card = find_node_by_a11y(harness.window(), accesskit::Role::Region, "Vessel types")
        .expect("legend_card");
    let legend_vis = harness
        .window()
        .visual_style(legend_card.id)
        .expect("legend_card visual style");
    assert_eq!(legend_vis.border.width, px(0.0));
    assert_eq!(
        legend_vis.corner_radius,
        CornerRadii::all(theme.radius.base)
    );
    assert_eq!(legend_vis.shadow, Some(theme.palette.shadow_floating));

    let map_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Region,
        "Shipping Chokepoints",
    )
    .expect("map region node");
    assert_non_zero_area(harness.window(), map_node.id);
    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_contained_within(harness.window(), map_node.id, pane_container, 2.0);
    let map_rect = harness.rect_of(map_node.id);

    assert!(harness.pump_until_idle(60).idle);
    let img_initial = harness.readback();
    assert_not_blank(&img_initial);
    assert_region_non_uniform(&img_initial, map_rect);

    rig.push_chokepoint(make_delta(
        1,
        10,
        11,
        vec![make_ship(
            351_000_004,
            "PANAMA EXPRESS",
            60,
            Some("PA"),
            "MUSCAT",
        )],
        vec![make_position(351_000_004, 24.40, 58.10, Some(120))],
        vec![422_000_003],
    ));
    harness.pump_until(Duration::from_secs(3), |h| {
        h.visible_texts().iter().any(|t| t.contains("Passenger"))
            && !h.visible_texts().iter().any(|t| t.contains("Fishing"))
    });
    assert_eq!(
        a11y_value_of(harness.window(), accesskit::Role::Status, "Vessel count").as_deref(),
        Some("3")
    );

    let map_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Region,
        "Shipping Chokepoints",
    )
    .expect("map region");
    let proj = Projection::new(Camera::default(), [map_node.width, map_node.height]);
    let vessel_local = proj.screen(project(56.25, 26.35));
    let vessel_win_x = map_node.x + vessel_local[0];
    let vessel_win_y = map_node.y + vessel_local[1];

    let img_before_hover = harness.readback();
    harness.hover(vessel_win_x + 3.0, vessel_win_y - 2.0);
    harness.pump_frame(16.6);

    assert_has_a11y_role(harness.window(), accesskit::Role::Tooltip, "SEA JEWEL");
    assert_contains_text(harness.window(), "Vessel name");
    assert_contains_text(harness.window(), "SEA JEWEL");
    assert_contains_text(harness.window(), "636000001");
    assert_contains_text(harness.window(), "9074729");
    assert_contains_text(harness.window(), "A8AB2");
    assert_contains_text(harness.window(), "LR");
    assert_contains_text(harness.window(), "FUJAIRAH");
    assert_contains_text(harness.window(), "150 × 32 m");
    assert_contains_text(harness.window(), "87°");
    assert_contains_text(harness.window(), "2023-11-14 22:13:20");
    assert_contains_text(harness.window(), "2023-11-14 21:13:20");
    assert_no_visible_text_overlap(harness.window());

    let img_with_hover = harness.readback();
    assert_region_changed(&img_before_hover, &img_with_hover, map_rect, 0.01);

    harness.set_time_zone(UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_contains_text(harness.window(), "2023-11-15 06:13:20");
    assert_contains_text(harness.window(), "2023-11-15 05:13:20");
    harness.set_time_zone(UtcOffset::UTC);
    assert_contains_text(harness.window(), "2023-11-14 22:13:20");

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "SEA JEWEL");
    assert_not_contains_text(harness.window(), "FUJAIRAH");

    harness.click_a11y(accesskit::Role::ComboBox, "Ship type");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "Tanker");
    harness.key_tap(KeyCode::End, Modifiers::empty());
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ListBoxOption,
        "Wing in ground",
    );
    assert_no_visible_text_overlap(harness.window());
    harness.key_tap(KeyCode::Home, Modifiers::empty());

    harness.click_a11y(accesskit::Role::ListBoxOption, "Tanker");
    harness.pump_frame(16.6);
    assert_eq!(
        a11y_value_of(harness.window(), accesskit::Role::Status, "Vessel count").as_deref(),
        Some("1")
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Tanker");
    assert!(harness.spy.last_saved_document().is_some());

    let img_before_zoom = harness.readback();
    let center_x = map_node.x + map_node.width * 0.5;
    let center_y = map_node.y + map_node.height * 0.5;
    for _ in 0..4 {
        harness.wheel_px(center_x, center_y, 0.0, -120.0, Modifiers::empty());
    }
    assert!(harness.pump_until_idle(60).idle);
    let img_after_zoom = harness.readback();
    assert_region_changed(&img_before_zoom, &img_after_zoom, map_rect, 0.02);

    harness.drag((center_x, center_y), (center_x - 140.0, center_y - 90.0), 6);
    assert!(harness.pump_until_idle(60).idle);
    let img_after_pan = harness.readback();
    assert_region_changed(&img_after_zoom, &img_after_pan, map_rect, 0.01);

    harness.click_a11y(accesskit::Role::Button, "Reset view");
    assert!(harness.pump_until_idle(60).idle);
    let img_after_reset = harness.readback();
    assert_region_changed(&img_after_pan, &img_after_reset, map_rect, 0.02);

    harness.spy.clear_open_urls();
    harness.click_a11y(accesskit::Role::Link, "OpenStreetMap");
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new_static(ATTRIBUTION_URL)]
    );

    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn sequence_gap_entitlement_view_plans_and_rpc_error_retry_recovery() {
    let (mut harness, rig) = spawn_widget_harness(
        ShippingChokepointsConfig::default(),
        Some(KytrixError::EntitlementRequired),
        true,
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("This account does not include the AIS vessel feed"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "View plans");
    assert_not_contains_text(harness.window(), "Vessel count");
    assert_no_visible_text_overlap(harness.window());

    harness.spy.clear_open_urls();
    harness.click_a11y(accesskit::Role::Button, "View plans");
    assert_eq!(
        harness.spy.open_urls(),
        vec![SmolStr::new(rig.account_portal_url())]
    );

    harness.set_account(None);
    assert_contains_text(harness.window(), "register or log in");

    rig.set_subscribe_error(Some(KytrixError::UpstreamUnavailable));
    harness.set_account(Some(rig.user_id.as_str()));
    let expected_upstream_msg = harness
        .host
        .language
        .text(KytrixError::UpstreamUnavailable.i18n_key());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(expected_upstream_msg.as_str()))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_subscribe_error(None);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    let kf1 = sample_keyframe(2, 10);
    wait_for_keyframe_delivery(&mut harness, &rig, &kf1, "3");
    assert_not_contains_text(harness.window(), expected_upstream_msg.as_str());

    let before_gap_producers = rig.producer_count();
    rig.mark_gap_all();
    harness.pump_until(Duration::from_secs(5), |_| {
        rig.producer_count() > before_gap_producers
    });
    let resync_kf = make_keyframe(
        2,
        20,
        vec![
            make_ship(636_000_001, "SEA JEWEL", 80, None, "FUJAIRAH"),
            make_ship(470_000_002, "GULF CARRIER", 70, Some("AE"), "JEBEL ALI"),
        ],
        vec![
            make_position(636_000_001, 26.35, 56.25, Some(87)),
            make_position(470_000_002, 25.55, 55.10, Some(180)),
        ],
    );
    wait_for_keyframe_delivery(&mut harness, &rig, &resync_kf, "2");

    rig.push_chokepoint(make_delta(2, 99, 100, Vec::new(), Vec::new(), Vec::new()));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Live updates have stopped"))
    });
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "Live updates have stopped",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_contains_text(harness.window(), "Vessel count");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::Button, "Retry");
    let kf2 = sample_keyframe(3, 1);
    harness.pump_until(Duration::from_secs(5), |h| {
        rig.push_chokepoint(kf2.clone());
        !h.visible_texts()
            .iter()
            .any(|t| t.contains("Live updates have stopped"))
    });
    assert_contains_text(harness.window(), "Vessel count");
    assert_no_visible_text_overlap(harness.window());

    rig.push_entitlement(2, false);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("This account does not include the AIS vessel feed"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "View plans");
    assert_not_contains_text(harness.window(), "Vessel count");

    rig.push_entitlement(3, true);
    let kf3 = sample_keyframe(4, 1);
    wait_for_keyframe_delivery(&mut harness, &rig, &kf3, "3");
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn locale_theme_warm_cache_restore_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<ShippingChokepointsWidget>()
        .expect("register shipping_chokepoints");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg = VersionedWidgetConfig::encode(&ShippingChokepointsConfig::default())
        .expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Hormuz"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.shipping_chokepoints"),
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
        widget_defaults: Default::default(),
    };

    let source = Arc::new(TestDataSource::new(None));
    let source_for_host: Arc<dyn KytrixDataSource> =
        Arc::clone(&source) as Arc<dyn KytrixDataSource>;
    let user_id = SmolStr::new_static(TEST_USER_ID);
    let user_id_for_host = user_id.clone();
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            services.insert::<dyn KytrixDataSource>(source_for_host);
            host.account.set(Some(user_id_for_host));
        },
    );
    let rig = TestRig { source, user_id };

    let kf = sample_keyframe(5, 1);
    wait_for_keyframe_delivery(&mut harness, &rig, &kf, "3");

    harness.click_a11y(accesskit::Role::ComboBox, "Ship type");
    harness.click_a11y(accesskit::Role::ListBoxOption, "Cargo");
    harness.pump_frame(16.6);
    assert_eq!(
        a11y_value_of(harness.window(), accesskit::Role::Status, "Vessel count").as_deref(),
        Some("1")
    );

    let map_node = find_node_by_a11y(
        harness.window(),
        accesskit::Role::Region,
        "Shipping Chokepoints",
    )
    .expect("map region");
    for _ in 0..3 {
        harness.wheel_px(
            map_node.x + map_node.width * 0.5,
            map_node.y + map_node.height * 0.5,
            0.0,
            -120.0,
            Modifiers::empty(),
        );
    }
    harness.pump_frame(16.6);
    let zoom_before_switch = a11y_value_of(
        harness.window(),
        accesskit::Role::Region,
        "Shipping Chokepoints",
    )
    .expect("region zoom value");
    assert!(!zoom_before_switch.ends_with("1.0x"));

    for _ in 0..4 {
        harness.wheel_px(
            map_node.x + map_node.width * 0.5,
            map_node.y + map_node.height * 0.5,
            0.0,
            120.0,
            Modifiers::empty(),
        );
    }
    harness.pump_frame(16.6);
    let zoom_after_out = a11y_value_of(
        harness.window(),
        accesskit::Role::Region,
        "Shipping Chokepoints",
    )
    .expect("region zoom value after zoom out");
    assert!(zoom_after_out.ends_with("1.0x"));

    for _ in 0..3 {
        harness.wheel_px(
            map_node.x + map_node.width * 0.5,
            map_node.y + map_node.height * 0.5,
            0.0,
            -120.0,
            Modifiers::empty(),
        );
    }
    harness.pump_frame(16.6);
    let zoom_before_switch = a11y_value_of(
        harness.window(),
        accesskit::Role::Region,
        "Shipping Chokepoints",
    )
    .expect("region zoom value");
    assert!(!zoom_before_switch.ends_with("1.0x"));

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "船舶数量");
    assert_contains_text(harness.window(), "船舶类型");
    assert_contains_text(harness.window(), "货船");
    assert_contains_text(harness.window(), "OpenStreetMap 贡献者");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "重置视图");
    assert_no_visible_text_overlap(harness.window());

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "Vessel count");

    {
        let (window, reactive) = harness
            .headless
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
    assert_not_contains_text(harness.window(), "Vessel count");

    {
        let (window, reactive) = harness
            .headless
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
    assert_contains_text(harness.window(), "Vessel count");
    assert_eq!(
        a11y_value_of(harness.window(), accesskit::Role::Status, "Vessel count").as_deref(),
        Some("1")
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "Cargo");
    let zoom_after_switch = a11y_value_of(
        harness.window(),
        accesskit::Role::Region,
        "Shipping Chokepoints",
    )
    .expect("restored zoom value");
    assert_eq!(zoom_after_switch, zoom_before_switch);

    harness.run_standard_ui_gates();

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);
    assert_no_visible_text_overlap(harness.window());

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    assert_region_non_uniform(&harness.readback(), pane_rect);

    let title_node =
        find_node_by_text(harness.window(), "Vessel count").expect("vessel count node");
    assert_contained_within(harness.window(), title_node.id, pane_node, 2.0);
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn missing_connector_reports_unavailable_and_recovers_on_retry() {
    let mut harness = WidgetHarness::for_widget::<ShippingChokepointsWidget>(
        i18n_locales::catalog::embedded(),
        ShippingChokepointsConfig::default(),
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static(TEST_USER_ID)));
        },
    );

    assert_contains_text(harness.window(), "The Kytrix service connector is closed");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    let source = Arc::new(TestDataSource::new(None));
    let source_for_host: Arc<dyn KytrixDataSource> =
        Arc::clone(&source) as Arc<dyn KytrixDataSource>;
    harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(source_for_host);
    harness.click_a11y(accesskit::Role::Button, "Retry");

    let kf = sample_keyframe(9, 1);
    harness.pump_until(Duration::from_secs(5), |h| {
        source.push_chokepoint(kf.clone());
        h.visible_texts().iter().any(|t| t.contains("Vessel count"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);
}

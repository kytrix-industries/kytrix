use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use data_core::{download::BoxFuture, stream::DataStream, time::UnixMillis};
use i18n::locale::Locale;
use kytrix_model::{
    domains::{
        CalendarDate, CryptoEtfSnapshot, EconomicCalendarSnapshot, EtfAsset as ModelEtfAsset,
        EtfAssetTable, EtfFlowRow, FearAndGreedSnapshot, MarketIndexQuote, MarketIndicesCatalog,
        NewsEvent, PentagonPizzaIndexSnapshot, ShippingArea, ShippingUpdate, WalletChain,
        WalletSelection, WalletTransfer, XFeedEvent, XPostsBatch, XSelection, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{PlanCode, PlanFeatures, SessionEntitlements},
};
use proptest::prelude::*;
use smol_str::SmolStr;
use time::{Date, Month};
use tokio::sync::{Notify, watch};
use ui::{
    event::InputKind,
    headless::HeadlessBackend,
    math::{LogicalSize, px},
    theme::MarketColorScheme,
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
use widget_crypto_etf::{
    config::CryptoEtfConfig,
    model::{
        EtfAsset, EtfFundSelection, EtfParseError, EtfSnapshot, EtfWindow, format_header_date,
        format_money, format_signed_money, strip_paragraph_markup,
    },
    widget::CryptoEtfWidget,
};

fn calendar_date(date: Date) -> CalendarDate {
    CalendarDate {
        year: date.year() as i16,
        month: u8::from(date.month()),
        day: date.day(),
    }
}

fn cal(year: i16, month: u8, day: u8) -> CalendarDate {
    CalendarDate { year, month, day }
}

fn build_rich_model_etf() -> CryptoEtfSnapshot {
    let mut btc_rows = Vec::with_capacity(40);
    let start_julian = Date::from_calendar_date(2026, Month::February, 4)
        .expect("start date")
        .to_julian_day();
    for offset in 0..40_i32 {
        let date = calendar_date(Date::from_julian_day(start_julian + offset).expect("day date"));
        let row = if offset == 39 {
            EtfFlowRow {
                date,
                values: vec![Some(120.5), Some(-45.2)],
                total: Some(75.3),
            }
        } else if offset == 0 {
            EtfFlowRow {
                date,
                values: vec![Some(1_000.0), None],
                total: Some(1_000.0),
            }
        } else if offset % 3 == 0 {
            EtfFlowRow {
                date,
                values: vec![Some(50.0), Some(-80.0)],
                total: Some(-30.0),
            }
        } else {
            EtfFlowRow {
                date,
                values: vec![Some(40.0), Some(10.0)],
                total: Some(50.0),
            }
        };
        btc_rows.push(row);
    }

    let eth_rows = vec![
        EtfFlowRow {
            date: cal(2026, 3, 11),
            values: vec![Some(210.0), Some(40.0)],
            total: Some(250.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 12),
            values: vec![Some(-30.0), Some(15.0)],
            total: Some(-15.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 13),
            values: vec![Some(95.0), None],
            total: Some(95.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 14),
            values: vec![Some(45.0), Some(-15.0)],
            total: Some(30.0),
        },
        EtfFlowRow {
            date: cal(2026, 3, 15),
            values: vec![Some(-80.5), Some(20.0)],
            total: Some(-60.5),
        },
    ];

    let hype_rows = vec![EtfFlowRow {
        date: cal(2026, 3, 15),
        values: vec![Some(12.5)],
        total: Some(12.5),
    }];

    CryptoEtfSnapshot {
        assets: vec![
            EtfAssetTable {
                asset: ModelEtfAsset::Btc,
                tickers: vec![SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")],
                rows: btc_rows,
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Eth,
                tickers: vec![SmolStr::new_static("ETHA"), SmolStr::new_static("FETH")],
                rows: eth_rows,
            },
            EtfAssetTable {
                asset: ModelEtfAsset::Hype,
                tickers: vec![SmolStr::new_static("BHYP")],
                rows: hype_rows,
            },
        ],
        updated_at_ms: UnixMillis::new(1_773_532_800_000).expect("valid ts"),
    }
}

fn build_updated_model_etf() -> CryptoEtfSnapshot {
    let mut data = build_rich_model_etf();
    data.assets[0].rows.push(EtfFlowRow {
        date: cal(2026, 3, 16),
        values: vec![Some(310.0), Some(-10.0)],
        total: Some(300.0),
    });
    data
}

fn entitlements(crypto_etf: bool) -> SessionEntitlements {
    SessionEntitlements {
        revision: 1,
        plan: if crypto_etf {
            PlanCode::Pro
        } else {
            PlanCode::Free
        },
        features: PlanFeatures {
            crypto_etf,
            ..PlanFeatures::default()
        },
        next_change_at: None,
    }
}

struct GatedHub {
    hub: InMemoryKytrixHub,
    subscribe_gate: Mutex<Option<Arc<Notify>>>,
}

impl GatedHub {
    fn new(initial: Result<Option<CryptoEtfSnapshot>, KytrixError>) -> Self {
        let hub = InMemoryKytrixHub::new();
        hub.state.write().etf = initial;
        hub.set_entitlements(Some(entitlements(true)));
        Self {
            hub,
            subscribe_gate: Mutex::new(None),
        }
    }

    fn hold_next_subscribe(&self) -> Arc<Notify> {
        let notify = Arc::new(Notify::new());
        *self
            .subscribe_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&notify));
        notify
    }
}

impl KytrixDataSource for GatedHub {
    fn account_portal_url(&self) -> &str {
        self.hub.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.hub.subscribe_entitlements()
    }

    fn subscribe_crypto_etf(
        &self,
    ) -> BoxFuture<'_, Result<DataStream<CryptoEtfSnapshot>, KytrixError>> {
        let gate = self
            .subscribe_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Box::pin(async move {
            if let Some(notify) = gate {
                notify.notified().await;
            }
            self.hub.subscribe_crypto_etf().await
        })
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
    source: Arc<GatedHub>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_etf(&self, result: Result<Option<CryptoEtfSnapshot>, KytrixError>) {
        self.source.hub.state.write().etf = result;
    }

    fn push_snapshot(&self, snapshot: CryptoEtfSnapshot) {
        let mut st = self.source.hub.state.write();
        st.etf = Ok(Some(snapshot.clone()));
        for prod in &st.etf_producers {
            if !prod.is_closed() {
                let _ = prod.try_push(snapshot.clone());
            }
        }
    }

    fn set_entitled(&self, allowed: bool) {
        self.source
            .hub
            .set_entitlements(Some(entitlements(allowed)));
    }

    fn hold_next_subscribe(&self) -> Arc<Notify> {
        self.source.hold_next_subscribe()
    }
}

fn spawn_widget_harness(
    config: CryptoEtfConfig,
    initial: Result<Option<CryptoEtfSnapshot>, KytrixError>,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<CryptoEtfWidget>(
        i18n_locales::catalog::embedded(),
        config,
        move |_rt, services, host| {
            let source = Arc::new(GatedHub::new(initial));
            let user_id = SmolStr::new_static("test-user");
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
            if signed_in {
                host.account.set(Some(user_id.clone()));
            }
            *rig_init.lock().expect("rig slot") = Some(TestRig { source, user_id });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("test rig initialized");
    (harness, rig)
}

#[test]
fn model_dynamic_parsing_validation_and_config_roundtrip() {
    assert_eq!(CryptoEtfWidget::DESCRIPTOR.id.as_str(), "kytrix.crypto_etf");
    assert_eq!(
        CryptoEtfWidget::DESCRIPTOR.display_name_key,
        "widget.names.crypto_etf"
    );
    assert_eq!(
        CryptoEtfWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.crypto_etf")
    );
    assert_eq!(CryptoEtfWidget::DESCRIPTOR.category, WidgetCategory::Macro);
    assert_eq!(
        CryptoEtfWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );

    let custom_cfg = CryptoEtfConfig {
        asset: EtfAsset::Eth,
        fund: EtfFundSelection::Named(SmolStr::new_static("ETHA")),
        window: EtfWindow::Days180,
    };
    let encoded = VersionedWidgetConfig::encode(&custom_cfg).expect("encode config");
    assert_eq!(encoded.schema_version, CryptoEtfConfig::SCHEMA_VERSION);
    assert_eq!(encoded.decode::<CryptoEtfConfig>(), Some(custom_cfg));
    assert_eq!(
        CryptoEtfConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    let empty_payload = serde_json::from_str::<CryptoEtfConfig>("{}").expect("empty object config");
    assert_eq!(empty_payload, CryptoEtfConfig::default());

    let malformed = serde_json::from_str::<VersionedWidgetConfig>(
        r#"{"schema_version":1,"payload":"corrupt"}"#,
    )
    .expect("envelope parse");
    assert_eq!(malformed.decode::<CryptoEtfConfig>(), None);
    assert_eq!(
        decode_or_default::<CryptoEtfConfig>(Some(malformed)),
        CryptoEtfConfig::default()
    );

    let parsed = EtfSnapshot::from_model(build_rich_model_etf()).expect("valid rich snapshot");
    let btc = parsed.dataset(EtfAsset::Btc);
    assert_eq!(btc.days.len(), 40);
    assert_eq!(
        btc.funds.as_ref(),
        &[SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")]
    );
    assert_eq!(btc.days_for_window(EtfWindow::Days30).len(), 30);
    assert_eq!(btc.days_for_window(EtfWindow::All).len(), 40);

    let latest_btc = btc.days.last().expect("latest btc day");
    assert_eq!(format_header_date(latest_btc.date), "2026-03-15");
    assert!((latest_btc.total_flow - 75.3).abs() < 1e-6);
    assert_eq!(latest_btc.fund_flows[0], Some(120.5));
    assert_eq!(latest_btc.fund_flows[1], Some(-45.2));
    assert!(parsed.dataset(EtfAsset::Sol).is_empty());

    let mut valid_fund_cfg = CryptoEtfConfig {
        asset: EtfAsset::Btc,
        fund: EtfFundSelection::Named(SmolStr::new_static("IBIT")),
        window: EtfWindow::Days30,
    };
    assert!(!valid_fund_cfg.sanitize_for_dataset(&btc));
    assert_eq!(
        valid_fund_cfg.fund,
        EtfFundSelection::Named(SmolStr::new_static("IBIT"))
    );

    let mut bad_fund_cfg = CryptoEtfConfig {
        asset: EtfAsset::Btc,
        fund: EtfFundSelection::Named(SmolStr::new_static("NONEXISTENT")),
        window: EtfWindow::Days30,
    };
    assert!(bad_fund_cfg.sanitize_for_dataset(&btc));
    assert_eq!(bad_fund_cfg.fund, EtfFundSelection::All);

    let invalid_date_data = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT")],
            rows: vec![EtfFlowRow {
                date: cal(2026, 2, 30),
                values: vec![Some(10.0)],
                total: Some(10.0),
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(invalid_date_data),
        Err(EtfParseError::InvalidDate {
            asset: EtfAsset::Btc,
            ..
        })
    ));

    let invalid_num_data = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Eth,
            tickers: vec![SmolStr::new_static("ETHA")],
            rows: vec![EtfFlowRow {
                date: cal(2026, 3, 15),
                values: vec![Some(f64::NAN)],
                total: None,
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(invalid_num_data),
        Err(EtfParseError::NonFiniteTotal {
            asset: EtfAsset::Eth,
            ..
        })
    ));

    let overflow_data = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT"), SmolStr::new_static("FBTC")],
            rows: vec![EtfFlowRow {
                date: cal(2026, 3, 15),
                values: vec![Some(1e308), Some(1e308)],
                total: None,
            }],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(overflow_data),
        Err(EtfParseError::NonFiniteTotal {
            asset: EtfAsset::Btc,
            ..
        })
    ));

    let cumulative_overflow = CryptoEtfSnapshot {
        assets: vec![EtfAssetTable {
            asset: ModelEtfAsset::Btc,
            tickers: vec![SmolStr::new_static("IBIT")],
            rows: vec![
                EtfFlowRow {
                    date: cal(2026, 3, 14),
                    values: vec![Some(1e308)],
                    total: Some(1e308),
                },
                EtfFlowRow {
                    date: cal(2026, 3, 15),
                    values: vec![Some(1e308)],
                    total: Some(1e308),
                },
            ],
        }],
        updated_at_ms: UnixMillis::ZERO,
    };
    assert!(matches!(
        EtfSnapshot::from_model(cumulative_overflow),
        Err(EtfParseError::NonFiniteAssets {
            asset: EtfAsset::Btc,
            ..
        })
    ));

    assert_eq!(format_money(950.5), "$950.50M");
    assert_eq!(format_money(1_250.0), "$1.25B");
    assert_eq!(format_signed_money(75.3), "+$75.30M");
    assert_eq!(format_signed_money(-45.2), "-$45.20M");
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Sign in required.</p>"),
        "Sign in required."
    );
}

proptest! {
    #[test]
    fn prop_config_roundtrip_and_sanitize(
        asset_idx in 0usize..4,
        window_idx in 0usize..5,
        fund_name in prop_oneof![
            Just(None),
            Just(Some("IBIT".to_owned())),
            Just(Some("FBTC".to_owned())),
            "[A-Z]{2,8}".prop_map(Some),
        ],
    ) {
        let asset = EtfAsset::ALL[asset_idx];
        let window = EtfWindow::ALL[window_idx];
        let fund = match fund_name {
            None => EtfFundSelection::All,
            Some(name) => EtfFundSelection::Named(SmolStr::new(name)),
        };
        let cfg = CryptoEtfConfig { asset, fund, window };
        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode");
        let decoded = encoded.decode::<CryptoEtfConfig>();
        prop_assert_eq!(decoded.as_ref(), Some(&cfg));

        let parsed = EtfSnapshot::from_model(build_rich_model_etf()).expect("parse rich");
        let ds = parsed.dataset(asset);
        let mut sanitized = cfg.clone();
        let changed = sanitized.sanitize_for_dataset(&ds);
        match &cfg.fund {
            EtfFundSelection::All => prop_assert!(!changed),
            EtfFundSelection::Named(name) => {
                if ds.fund_index(name.as_str()).is_some() {
                    prop_assert!(!changed);
                    prop_assert_eq!(sanitized.fund, EtfFundSelection::Named(name.clone()));
                } else {
                    prop_assert!(changed);
                    prop_assert_eq!(sanitized.fund, EtfFundSelection::All);
                }
            }
        }
    }

    #[test]
    fn prop_money_formatting_invariants(
        cents in 1i64..10_000_000,
        negative in any::<bool>(),
    ) {
        let magnitude = cents as f64 / 100.0;
        let value = if negative { -magnitude } else { magnitude };
        let money = format_money(value);
        prop_assert!(money.starts_with('$') || money.starts_with("-$"));
        let signed = format_signed_money(value);
        if value > 0.0 {
            prop_assert!(signed.starts_with("+$"));
        } else if value < 0.0 {
            prop_assert!(signed.starts_with("-$"));
        }
    }
}

#[test]
fn signed_out_loading_sign_in_selectors_hover_and_pixel_updates() {
    let (mut harness, rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(build_rich_model_etf())),
        false,
    );

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "+$75.30M");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    let gate = rig.hold_next_subscribe();
    let connecting_label = harness.host.language.text("common.connecting");
    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_frames(2, 16.6);
    assert_contains_text(harness.window(), connecting_label.as_str());
    assert_not_contains_text(harness.window(), "+$75.30M");
    assert_no_visible_text_overlap(harness.window());
    gate.notify_one();

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$75.30M"))
    });

    assert_contains_text(harness.window(), "2026-03-15");
    assert_contains_text(harness.window(), "ETF net inflow");
    assert_contains_text(harness.window(), "Total net assets");
    assert_contains_text(harness.window(), "Daily net inflow/outflow (M)");
    assert_contains_text(harness.window(), "Total net assets (M)");

    assert_has_a11y_role(harness.window(), accesskit::Role::RadioGroup, "ETF asset");
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "BTC");
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "ETH");
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "SOL");
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "HYPE");
    assert_has_a11y_role(harness.window(), accesskit::Role::ComboBox, "ETF fund: All");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: 30 days",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Canvas, "ETF chart");

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_container);

    let canvas_dump =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    assert_non_zero_area(harness.window(), canvas_dump.id);
    assert_contained_within(harness.window(), canvas_dump.id, pane_container, 2.0);
    let kpi_node = find_node_by_text(harness.window(), "+$75.30M").expect("kpi value node");
    assert_contained_within(harness.window(), kpi_node.id, pane_container, 2.0);
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    let pane_rect = harness.rect_of(pane_container);
    let chart_rect = harness.rect_of(canvas_dump.id);
    let img_btc_all_30 = harness.readback();
    assert_not_blank(&img_btc_all_30);
    assert_region_non_uniform(&img_btc_all_30, chart_rect);

    let hover_x = chart_rect.origin.x.value() + chart_rect.size.width.value() * 0.14;
    let hover_y = chart_rect.origin.y.value() + chart_rect.size.height.value() * 0.45;
    harness.hover(hover_x, hover_y);
    harness.pump_frame(16.6);

    assert_not_contains_text(harness.window(), "2026-03-15");
    let feb_date_hits = harness
        .visible_texts()
        .iter()
        .filter(|t| t.starts_with("2026-02-"))
        .count();
    assert!(
        feb_date_hits >= 2,
        "expected both KPI strip and clamped tooltip to display hovered date, got {feb_date_hits} hits: {:?}",
        harness.visible_texts()
    );
    assert_no_visible_text_overlap(harness.window());
    let img_hovered = harness.readback();
    assert_region_changed(&img_btc_all_30, &img_hovered, chart_rect, 0.004);

    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "2026-03-15");
    assert_contains_text(harness.window(), "+$75.30M");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::ComboBox, "ETF fund: All");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBox, "options");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "IBIT");
    assert_has_a11y_role(harness.window(), accesskit::Role::ListBoxOption, "FBTC");
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::ListBoxOption, "GBTC").is_none(),
        "inactive fund tickers should be omitted"
    );

    harness.click_a11y(accesskit::Role::ListBoxOption, "FBTC");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "FBTC net outflow");
    assert_contains_text(harness.window(), "-$45.20M");
    assert_not_contains_text(harness.window(), "Total net assets");
    assert_no_visible_text_overlap(harness.window());
    let img_btc_fbtc = harness.readback();
    assert_region_changed(&img_btc_all_30, &img_btc_fbtc, pane_rect, 0.004);

    harness.hover(hover_x, hover_y);
    harness.pump_frame(16.6);
    assert_not_contains_text(harness.window(), "Total net assets");
    assert_no_visible_text_overlap(harness.window());
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);

    harness.click_a11y(accesskit::Role::ComboBox, "ETF fund: FBTC");
    harness.click_a11y(accesskit::Role::ListBoxOption, "All");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "Total net assets");

    let img_before_window = harness.readback();
    harness.click_a11y(accesskit::Role::ComboBox, "ETF time window: 30 days");
    harness.click_a11y(accesskit::Role::ListBoxOption, "All");
    harness.pump_frame(16.6);
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::ComboBox,
        "ETF time window: All",
    );
    assert_no_visible_text_overlap(harness.window());
    let img_after_window = harness.readback();
    assert_region_changed(&img_before_window, &img_after_window, pane_rect, 0.004);

    harness.click_a11y(accesskit::Role::RadioButton, "ETH");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "ETF net outflow");
    assert_contains_text(harness.window(), "-$60.50M");
    assert_contains_text(harness.window(), "$299.50M");
    assert_no_visible_text_overlap(harness.window());
    let img_eth = harness.readback();
    assert_region_changed(&img_after_window, &img_eth, pane_rect, 0.004);

    harness.click_a11y(accesskit::Role::RadioButton, "HYPE");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "+$12.50M");
    assert_contains_text(harness.window(), "$12.50M");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::RadioButton, "SOL");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "The ETF answer contained no trading days");
    assert_has_a11y_role(harness.window(), accesskit::Role::RadioButton, "BTC");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::RadioButton, "BTC");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "+$75.30M");

    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    assert_not_contains_text(harness.window(), "+$75.30M");
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn empty_state_push_updates_entitlement_and_retry_recovery() {
    let (mut harness, rig) = spawn_widget_harness(
        CryptoEtfConfig::default(),
        Ok(Some(CryptoEtfSnapshot::default())),
        true,
    );

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The ETF answer contained no trading days"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    rig.push_snapshot(build_rich_model_etf());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$75.30M"))
    });
    assert_no_visible_text_overlap(harness.window());

    rig.push_snapshot(build_updated_model_etf());
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$300.00M"))
    });
    assert_contains_text(harness.window(), "2026-03-16");

    rig.set_entitled(false);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Your current plan does not include this feature"))
    });
    assert_not_contains_text(harness.window(), "+$300.00M");

    rig.set_entitled(true);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$300.00M"))
    });

    rig.set_etf(Err(KytrixError::UpstreamUnavailable));
    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    harness.set_account(Some(rig.user_id.as_str()));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is temporarily unavailable"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_etf(Ok(Some(build_rich_model_etf())));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Total net assets"))
    });
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "+$75.30M");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn theme_market_scheme_locale_warm_cache_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<CryptoEtfWidget>()
        .expect("register crypto_etf");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let encoded_cfg =
        VersionedWidgetConfig::encode(&CryptoEtfConfig::default()).expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("ETF"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.crypto_etf"),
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

    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetHarness::for_workspace(
        i18n_locales::catalog::embedded(),
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::Auto,
        move |_rt, services, host| {
            let source = Arc::new(GatedHub::new(Ok(Some(build_rich_model_etf()))));
            let user_id = SmolStr::new_static("test-user");
            services
                .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
            host.account.set(Some(user_id.clone()));
            *rig_init.lock().expect("rig slot") = Some(TestRig { source, user_id });
        },
    );
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("rig initialized");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("+$75.30M"))
    });

    let canvas =
        find_node_by_a11y(harness.window(), accesskit::Role::Canvas, "ETF chart").expect("canvas");
    let chart_rect = harness.rect_of(canvas.id);

    let img_intl = harness.readback();
    harness.set_market_scheme(MarketColorScheme::Asia);
    let img_asia = harness.readback();
    assert_region_changed(&img_intl, &img_asia, chart_rect, 0.004);
    harness.set_market_scheme(MarketColorScheme::International);

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "日期");
    assert_contains_text(harness.window(), "总净资产");
    assert_contains_text(harness.window(), "30 天");
    let zh_hover_x = chart_rect.origin.x.value() + chart_rect.size.width.value() * 0.35;
    let zh_hover_y = chart_rect.origin.y.value() + chart_rect.size.height.value() * 0.45;
    harness.hover(zh_hover_x, zh_hover_y);
    harness.pump_frame(16.6);
    assert_no_visible_text_overlap(harness.window());
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);
    harness.set_language(Locale::En);

    harness.click_a11y(accesskit::Role::RadioButton, "ETH");
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "-$60.50M");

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
    assert_not_contains_text(harness.window(), "-$60.50M");

    rig.set_etf(Err(KytrixError::UpstreamUnavailable));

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
    assert_contains_text(harness.window(), "-$60.50M");
    assert_contains_text(harness.window(), "$299.50M");

    harness.set_time_zone(time::UtcOffset::from_hms(8, 0, 0).expect("utc+8"));
    assert_no_visible_text_overlap(harness.window());
    harness.set_time_zone(time::UtcOffset::UTC);

    rig.set_etf(Ok(Some(build_rich_model_etf())));
    harness.run_standard_ui_gates();

    harness.resize(420.0, 340.0);
    harness.pump_frame(16.6);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);
    harness.pump_frame(16.6);
    assert_no_visible_text_overlap(harness.window());

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    let img = harness.readback();
    assert_region_non_uniform(&img, pane_rect);

    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn missing_connector_reports_unavailable_and_recovers_when_injected() {
    let mut harness = WidgetHarness::for_widget::<CryptoEtfWidget>(
        i18n_locales::catalog::embedded(),
        CryptoEtfConfig::default(),
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(harness.window(), "The ETF data stream is unavailable");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let hub = Arc::new(InMemoryKytrixHub::new());
    hub.state.write().etf = Ok(Some(build_rich_model_etf()));
    harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(hub as Arc<dyn KytrixDataSource>);
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Total net assets"))
    });
    harness
        .headless
        .inject_input(harness.win, InputKind::PointerLeave);
    harness.pump_frame(16.6);
    assert_contains_text(harness.window(), "+$75.30M");
    assert_contains_text(harness.window(), "2026-03-15");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

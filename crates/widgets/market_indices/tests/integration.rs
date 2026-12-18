use std::{
    collections::BTreeMap,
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
        CryptocurrencyEtf, FearAndGreedIndex, FinancialCalendar,
        FinancialIndexCategory as ModelCategory, FinancialIndexDefinition as ModelDefinition,
        FinancialIndexTick, FinancialIndicesCatalog, LocalizedLabel, NewsItem, PentagonPizzaIndex,
        ShippingArea, ShippingUpdate, WalletChain, WalletSelection, WalletSelectionsPage,
        WalletTransfer, XPostsBatch, XSelection, XSelectionsPage, XStreamEvent, XUserProfile,
    },
    error::{KytrixError, MutationOutcome},
    memory::InMemoryKytrixHub,
    ports::KytrixDataSource,
    session::{EntitlementValue, PlanCode, SessionEntitlements},
};
use proptest::prelude::*;
use smol_str::{SmolStr, format_smolstr};
use tokio::sync::watch;
use ui::{
    event::{KeyCode, Modifiers},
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
        WorkspacesDocument,
    },
    registry::WidgetRegistry,
};
use widget_market_indices::{
    config::{MarketIndicesConfig, MarketIndicesDisplayMode},
    model::{
        LocalizedMarketIndexName, MAX_CODE_CHARS, MAX_MANIFEST_CATEGORIES, MAX_NAME_CHARS,
        MAX_SELECTED_INDICES, MarketIndexDirection, MarketIndexQuote, MarketIndexTopic,
        MarketIndicesDataError, MarketIndicesInvalidReason, SelectedMarketIndex, format_percent,
        format_price, format_signed_cents, normalize_selection, prepare_catalog,
        reconcile_selection, strip_paragraph_markup,
    },
    ui::grid_columns,
    widget::MarketIndicesWidget,
};

fn topic(code: &str) -> MarketIndexTopic {
    MarketIndexTopic::from_code(code).expect("valid test topic")
}

fn label(en: &str, zh: &str) -> LocalizedLabel {
    LocalizedLabel {
        en: SmolStr::new(en),
        zh: SmolStr::new(zh),
    }
}

fn selected(code: &str, en: &str, zh: &str) -> SelectedMarketIndex {
    SelectedMarketIndex {
        topic: topic(code),
        name: LocalizedMarketIndexName::new(SmolStr::new(en), SmolStr::new(zh))
            .expect("valid test localized name"),
    }
}

fn sample_manifest() -> FinancialIndicesCatalog {
    FinancialIndicesCatalog {
        categories: vec![
            ModelCategory {
                code: SmolStr::new_static("asia"),
                name: label("Asia", "亚洲"),
            },
            ModelCategory {
                code: SmolStr::new_static("america"),
                name: label("America", "美洲"),
            },
        ],
        indices: vec![
            ModelDefinition {
                code: SmolStr::new_static("HSI"),
                category: SmolStr::new_static("asia"),
                name: label("Hang Seng Index", "恒生指数"),
                request_code: SmolStr::new_static(".HSI"),
            },
            ModelDefinition {
                code: SmolStr::new_static("N225"),
                category: SmolStr::new_static("asia"),
                name: label("Nikkei 225", "日经 225"),
                request_code: SmolStr::new_static(".N225"),
            },
            ModelDefinition {
                code: SmolStr::new_static("SPX"),
                category: SmolStr::new_static("america"),
                name: label("S&P 500", "标普 500"),
                request_code: SmolStr::new_static(".SPX"),
            },
            ModelDefinition {
                code: SmolStr::new_static("NDX"),
                category: SmolStr::new_static("america"),
                name: label("Nasdaq 100", "纳斯达克 100"),
                request_code: SmolStr::new_static(".NDX"),
            },
        ],
    }
}

fn large_manifest(count: usize) -> FinancialIndicesCatalog {
    let mut indices = Vec::with_capacity(count);
    for idx in 0..count {
        indices.push(ModelDefinition {
            code: format_smolstr!("IDX{idx:02}"),
            category: SmolStr::new_static("global"),
            name: LocalizedLabel {
                en: format_smolstr!("Global Index {idx:02}"),
                zh: format_smolstr!("全球指数 {idx:02}"),
            },
            request_code: format_smolstr!(".IDX{idx:02}"),
        });
    }
    FinancialIndicesCatalog {
        categories: vec![ModelCategory {
            code: SmolStr::new_static("global"),
            name: label("Global", "全球"),
        }],
        indices,
    }
}

fn entitlements_with_limit(limit: u32) -> SessionEntitlements {
    let mut values = BTreeMap::new();
    values.insert(
        SmolStr::new_static("financial_indices"),
        EntitlementValue::Limit(limit),
    );
    SessionEntitlements {
        revision: 1,
        plan: PlanCode::Pro,
        values,
        catalog: Vec::new(),
        next_change_at: None,
    }
}

struct TestSource {
    hub: InMemoryKytrixHub,
    _entitlements_guard: watch::Receiver<Option<SessionEntitlements>>,
    subscribe_error: Mutex<Option<KytrixError>>,
}

impl TestSource {
    fn new(
        manifest: Result<FinancialIndicesCatalog, KytrixError>,
        limit: u32,
        subscribe_error: Option<KytrixError>,
    ) -> Self {
        let hub = InMemoryKytrixHub::new();
        let entitlements_guard = hub.subscribe_entitlements();
        hub.state.write().indices = manifest;
        hub.set_entitlements(Some(entitlements_with_limit(limit)));
        Self {
            hub,
            _entitlements_guard: entitlements_guard,
            subscribe_error: Mutex::new(subscribe_error),
        }
    }

    fn set_manifest(&self, result: Result<FinancialIndicesCatalog, KytrixError>) {
        self.hub.state.write().indices = result;
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        *self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn push_quote(
        &self,
        code: &str,
        last_cents: u32,
        open_cents: u32,
        is_trading: bool,
        timestamp: i64,
    ) {
        let tick = FinancialIndexTick {
            code: SmolStr::new(code),
            last_cents,
            open_cents,
            high_cents: last_cents.max(open_cents),
            low_cents: last_cents.min(open_cents),
            close_cents: open_cents,
            is_trading,
            timestamp: UnixMillis::new(timestamp).expect("non-negative timestamp"),
        };
        let state = self.hub.state.read();
        for producer in &state.index_producers {
            if !producer.is_closed() {
                let _ = producer.try_push(tick.clone());
            }
        }
    }
}

impl KytrixDataSource for TestSource {
    fn account_portal_url(&self) -> &str {
        self.hub.account_portal_url()
    }

    fn subscribe_entitlements(&self) -> watch::Receiver<Option<SessionEntitlements>> {
        self.hub.subscribe_entitlements()
    }

    fn fetch_cryptocurrency_etf(&self) -> BoxFuture<'_, Result<CryptocurrencyEtf, KytrixError>> {
        self.hub.fetch_cryptocurrency_etf()
    }

    fn fetch_financial_indices(
        &self,
    ) -> BoxFuture<'_, Result<FinancialIndicesCatalog, KytrixError>> {
        self.hub.fetch_financial_indices()
    }

    fn fetch_financial_calendar(&self) -> BoxFuture<'_, Result<FinancialCalendar, KytrixError>> {
        self.hub.fetch_financial_calendar()
    }

    fn fetch_fear_and_greed(&self) -> BoxFuture<'_, Result<FearAndGreedIndex, KytrixError>> {
        self.hub.fetch_fear_and_greed()
    }

    fn fetch_pentagon_pizza(&self) -> BoxFuture<'_, Result<PentagonPizzaIndex, KytrixError>> {
        self.hub.fetch_pentagon_pizza()
    }

    fn subscribe_news(&self) -> BoxFuture<'_, Result<DataStream<NewsItem>, KytrixError>> {
        self.hub.subscribe_news()
    }

    fn subscribe_financial_indices(
        &self,
        codes: Vec<SmolStr>,
    ) -> BoxFuture<'_, Result<DataStream<FinancialIndexTick>, KytrixError>> {
        if let Some(error) = self
            .subscribe_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return Box::pin(async move { Err(error) });
        }
        let fut = self.hub.subscribe_financial_indices(codes);
        if let Some(producer) = self.hub.state.read().index_producers.last() {
            producer.set_state(StreamState::Live);
        }
        fut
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
    ) -> BoxFuture<'_, Result<WalletSelectionsPage, KytrixError>> {
        self.hub.wallet_selections(chain)
    }

    fn add_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<WalletSelection>> {
        self.hub.add_wallet_selection(chain, address)
    }

    fn remove_wallet_selection(
        &self,
        chain: WalletChain,
        address: SmolStr,
    ) -> BoxFuture<'_, MutationOutcome<()>> {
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

    fn x_selections(&self) -> BoxFuture<'_, Result<XSelectionsPage, KytrixError>> {
        self.hub.x_selections()
    }

    fn add_x_selection(&self, username: SmolStr) -> BoxFuture<'_, MutationOutcome<XSelection>> {
        self.hub.add_x_selection(username)
    }

    fn remove_x_selection(&self, x_user_id: SmolStr) -> BoxFuture<'_, MutationOutcome<()>> {
        self.hub.remove_x_selection(x_user_id)
    }

    fn fetch_x_posts(&self) -> BoxFuture<'_, Result<XPostsBatch, KytrixError>> {
        self.hub.fetch_x_posts()
    }

    fn subscribe_x(&self) -> BoxFuture<'_, Result<DataStream<XStreamEvent>, KytrixError>> {
        self.hub.subscribe_x()
    }
}

struct TestRig {
    source: Arc<TestSource>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_manifest(&self, result: Result<FinancialIndicesCatalog, KytrixError>) {
        self.source.set_manifest(result);
    }

    fn set_subscribe_error(&self, error: Option<KytrixError>) {
        self.source.set_subscribe_error(error);
    }

    fn push_quote(
        &self,
        code: &str,
        last_price: u32,
        open_price: u32,
        is_trading: bool,
        timestamp: i64,
    ) {
        self.source
            .push_quote(code, last_price, open_price, is_trading, timestamp);
    }
}

fn spawn_harness(
    config: MarketIndicesConfig,
    manifest: Result<FinancialIndicesCatalog, KytrixError>,
    limit: u32,
    signed_in: bool,
) -> (WidgetHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness = WidgetHarness::for_widget::<MarketIndicesWidget>(
        i18n_locales::catalog::embedded(),
        config,
        move |_rt, services, host| {
            let source = Arc::new(TestSource::new(manifest, limit, None));
            let user_id = SmolStr::new_static("test-user-01");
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

fn decode_saved_config(doc: &WorkspacesDocument) -> Option<MarketIndicesConfig> {
    let entry = doc.entries.first()?;
    let WorkspaceLayout::Pane { pane } = &entry.layout else {
        return None;
    };
    let PaneContentSpec::Widget { config, .. } = &pane.content else {
        return None;
    };
    config
        .as_ref()
        .and_then(VersionedWidgetConfig::decode::<MarketIndicesConfig>)
}

#[test]
fn config_validation_descriptor_catalog_and_formatting() {
    assert_eq!(
        MarketIndicesWidget::DESCRIPTOR.id.as_str(),
        "kytrix.market_indices"
    );
    assert_eq!(
        MarketIndicesWidget::DESCRIPTOR.display_name_key,
        "widget.names.market_indices"
    );
    assert_eq!(
        MarketIndicesWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.market_indices")
    );
    assert_eq!(
        MarketIndicesWidget::DESCRIPTOR.category,
        WidgetCategory::Macro
    );
    assert_eq!(
        MarketIndicesWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(
        MarketIndicesConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    let dedup_cfg = MarketIndicesConfig::new(
        vec![
            selected("SPX", "S&P 500", "标普 500"),
            selected("HSI", "Hang Seng Index", "恒生指数"),
            selected("SPX", "S&P 500", "标普 500"),
        ],
        MarketIndicesDisplayMode::Table,
    )
    .expect("dedup config should validate");
    assert_eq!(dedup_cfg.selection().len(), 2);
    assert_eq!(dedup_cfg.selection()[0].topic.code(), "SPX");
    assert_eq!(dedup_cfg.selection()[1].topic.code(), "HSI");
    assert_eq!(dedup_cfg.mode(), MarketIndicesDisplayMode::Table);

    let encoded = VersionedWidgetConfig::encode(&dedup_cfg).expect("encode config");
    assert_eq!(encoded.schema_version, WidgetConfigSchemaVersion::V1);
    assert_eq!(
        encoded.decode::<MarketIndicesConfig>(),
        Some(dedup_cfg.clone())
    );

    let json = serde_json::to_string(&dedup_cfg).expect("serialize config");
    assert!(json.contains("\"selection\""));
    assert!(json.contains("\"mode\":\"Table\""));
    let parsed: MarketIndicesConfig = serde_json::from_str(&json).expect("deserialize config");
    assert_eq!(parsed, dedup_cfg);

    let at_cap: Vec<SelectedMarketIndex> = (0..MAX_SELECTED_INDICES)
        .map(|i| {
            selected(
                &format!("IDX{i}"),
                &format!("Index {i}"),
                &format!("指数 {i}"),
            )
        })
        .collect();
    assert_eq!(
        normalize_selection(&at_cap)
            .expect("256 items allowed")
            .len(),
        MAX_SELECTED_INDICES
    );
    let mut over_cap = at_cap;
    over_cap.push(selected("OVER", "Over", "超限"));
    assert_eq!(
        normalize_selection(&over_cap),
        Err(MarketIndicesDataError::SelectionCapacity {
            limit: MAX_SELECTED_INDICES,
        })
    );
    assert!(
        serde_json::from_str::<MarketIndicesConfig>(
            r#"{"selection":[{"topic":"HSI","name":{"en":" leading","zh":"恒生"}}],"mode":"Grid"}"#
        )
        .is_err()
    );

    let catalog = prepare_catalog(sample_manifest()).expect("sample manifest valid");
    assert_eq!(catalog.categories.len(), 2);
    assert_eq!(catalog.indices.len(), 4);
    assert_eq!(
        catalog
            .descriptors_for(Some(&SmolStr::new_static("asia")), Some("恒生"))
            .len(),
        1
    );
    assert_eq!(
        catalog
            .descriptors_for(Some(&SmolStr::new_static("america")), Some("spx"))
            .len(),
        1
    );
    assert!(
        catalog
            .descriptors_for(Some(&SmolStr::new_static("asia")), Some("SPX"))
            .is_empty()
    );

    let (reconciled, changed) = reconcile_selection(
        &[
            selected("HSI", "Hang Seng Index", "恒生指数"),
            selected("DELISTED", "Old Index", "已退市"),
        ],
        &catalog,
    );
    assert!(changed);
    assert_eq!(reconciled.len(), 1);
    assert_eq!(reconciled[0].topic.code(), "HSI");

    let mut dup_index = sample_manifest();
    dup_index.indices.push(dup_index.indices[0].clone());
    assert!(matches!(
        prepare_catalog(dup_index),
        Err(MarketIndicesDataError::Invalid(
            MarketIndicesInvalidReason::DuplicateMarketIndex { code }
        )) if code == "HSI"
    ));

    let mut unknown_cat = sample_manifest();
    unknown_cat.indices[0].category = SmolStr::new_static("unknown");
    assert!(matches!(
        prepare_catalog(unknown_cat),
        Err(MarketIndicesDataError::Invalid(
            MarketIndicesInvalidReason::UnknownCategory { .. }
        ))
    ));

    let mut overlong_name = sample_manifest();
    overlong_name.indices[0].name = label(&"x".repeat(MAX_NAME_CHARS + 1), "有效");
    assert!(matches!(
        prepare_catalog(overlong_name),
        Err(MarketIndicesDataError::Invalid(
            MarketIndicesInvalidReason::NameFormat
        ))
    ));

    let too_many_cats = FinancialIndicesCatalog {
        categories: (0..=MAX_MANIFEST_CATEGORIES)
            .map(|i| ModelCategory {
                code: format_smolstr!("c{i}"),
                name: label("Cat", "分类"),
            })
            .collect(),
        indices: Vec::new(),
    };
    assert_eq!(
        prepare_catalog(too_many_cats),
        Err(MarketIndicesDataError::ManifestCapacity {
            limit: MAX_MANIFEST_CATEGORIES,
        })
    );

    let tick = FinancialIndexTick {
        code: SmolStr::new_static("HSI"),
        last_cents: 21_050,
        open_cents: 20_000,
        high_cents: 21_200,
        low_cents: 19_900,
        close_cents: 20_000,
        is_trading: true,
        timestamp: UnixMillis::new(100).expect("valid ts"),
    };
    let quote = MarketIndexQuote::from_tick(&tick);
    assert_eq!(quote.change(), 1_050);
    assert_eq!(quote.direction(), MarketIndexDirection::Up);
    assert_eq!(format_price(quote.latest), "210.50");
    assert_eq!(format_signed_cents(quote.change()), "+10.50");
    assert_eq!(format_signed_cents(-250), "-2.50");
    assert_eq!(format_signed_cents(0), "0.00");
    assert_eq!(format_percent(quote.change_percent()), "+5.25%");
    assert_eq!(format_percent(None), "--");
    assert_eq!(
        strip_paragraph_markup("<p align=\"center\">Select at least one index</p>"),
        "Select at least one index"
    );
    assert_eq!(grid_columns(1280.0, 4), 4);
    assert_eq!(grid_columns(420.0, 4), 2);
}

proptest! {
    #[test]
    fn prop_topic_config_codec_and_quote_formatting(
        code in "[A-Z0-9]{1,16}",
        count in 0usize..=12,
        last_cents in 0_u32..=10_000_000,
        open_cents in 0_u32..=10_000_000,
        table_mode in any::<bool>(),
    ) {
        let parsed_topic = MarketIndexTopic::from_code(&code);
        prop_assert!(parsed_topic.is_some());
        prop_assert!(MarketIndexTopic::from_code("").is_none());
        let leading_space = format!(" {code}");
        prop_assert!(MarketIndexTopic::from_code(&leading_space).is_none());
        let too_long = "A".repeat(MAX_CODE_CHARS + 1);
        prop_assert!(MarketIndexTopic::from_code(&too_long).is_none());

        let items: Vec<SelectedMarketIndex> = (0..count)
            .map(|i| selected(&format!("{code}_{i}"), &format!("Name {i}"), &format!("名称 {i}")))
            .collect();
        let mode = if table_mode {
            MarketIndicesDisplayMode::Table
        } else {
            MarketIndicesDisplayMode::Grid
        };
        let cfg = MarketIndicesConfig::new(items, mode).expect("valid config");
        let encoded = VersionedWidgetConfig::encode(&cfg).expect("encode config");
        prop_assert_eq!(encoded.decode::<MarketIndicesConfig>(), Some(cfg));

        let tick = FinancialIndexTick {
            code: SmolStr::new(&code),
            last_cents,
            open_cents,
            high_cents: last_cents.max(open_cents),
            low_cents: last_cents.min(open_cents),
            close_cents: open_cents,
            is_trading: true,
            timestamp: UnixMillis::new(1).expect("ts"),
        };
        let quote = MarketIndexQuote::from_tick(&tick);
        let expected_dir = if last_cents < open_cents {
            MarketIndexDirection::Down
        } else if last_cents > open_cents {
            MarketIndexDirection::Up
        } else {
            MarketIndexDirection::Flat
        };
        prop_assert_eq!(quote.direction(), expected_dir);
        prop_assert_eq!(quote.change(), last_cents as i64 - open_cents as i64);
        prop_assert_eq!(quote.change_percent().is_some(), open_cents != 0);
        prop_assert!(format_price(last_cents).contains('.'));
    }
}

#[test]
fn signed_out_to_sign_in_reconciles_manifest_and_prunes_delisted_indices() {
    let config = MarketIndicesConfig::new(
        vec![
            selected("HSI", "Hang Seng Index", "恒生指数"),
            selected("DELISTED", "Removed Index", "已下架指数"),
        ],
        MarketIndicesDisplayMode::Grid,
    )
    .expect("valid initial config");

    let (mut harness, rig) = spawn_harness(config, Ok(sample_manifest()), 5, false);

    assert_contains_text(
        harness.window(),
        "You need to register or log in to use this feature.",
    );
    assert_not_contains_text(harness.window(), "<p");
    assert_not_contains_text(harness.window(), "Hang Seng Index");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.set_account(Some(rig.user_id.as_str()));

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Hang Seng Index"))
    });

    assert_not_contains_text(harness.window(), "Removed Index");
    assert_not_contains_text(harness.window(), "DELISTED");

    let saved = harness
        .spy
        .last_saved_document()
        .expect("pruning delisted index must mark config dirty");
    let saved_cfg = decode_saved_config(&saved).expect("decoded financial index config");
    assert_eq!(saved_cfg.selection().len(), 1);
    assert_eq!(saved_cfg.selection()[0].topic.code(), "HSI");

    rig.push_quote("HSI", 210_550, 208_000, true, 1_000);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("2105.50"))
    });
    assert_contains_text(harness.window(), "+25.50");
    assert_contains_text(harness.window(), "+1.23%");
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);

    harness.set_account(None);
    harness.pump_until(Duration::from_secs(2), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("You need to register or log in"))
    });
    assert_not_contains_text(harness.window(), "2105.50");
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn interactive_selector_modal_category_search_quota_and_live_quote_pixels() {
    let (mut harness, rig) = spawn_harness(
        MarketIndicesConfig::default(),
        Ok(sample_manifest()),
        2,
        true,
    );

    assert_contains_text(harness.window(), "Select at least one index");
    assert_not_contains_text(harness.window(), "<p");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Choose indices");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::RadioGroup,
        "segmented control",
    );
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(60).idle);

    harness.click_a11y(accesskit::Role::Button, "Choose indices");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Hang Seng Index"))
    });

    assert_has_a11y_role(harness.window(), accesskit::Role::Dialog, "Choose indices");
    assert_has_a11y_role(harness.window(), accesskit::Role::Tree, "Choose indices");
    assert_has_a11y_role(harness.window(), accesskit::Role::TreeItem, "Asia");
    assert_has_a11y_role(harness.window(), accesskit::Role::TreeItem, "America");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::TextInput,
        "Filter indices",
    );
    assert_has_a11y_role(harness.window(), accesskit::Role::Status, "Quota");
    assert_contains_text(harness.window(), "Added/Limit: 0/2");
    assert_contains_text(harness.window(), "Nikkei 225");
    assert_not_contains_text(harness.window(), "S&P 500");
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::TextInput, "Filter indices");
    harness.type_text("Nikkei");
    assert_contains_text(harness.window(), "Nikkei 225");
    assert_not_contains_text(harness.window(), "Hang Seng Index");

    harness.type_text("zzzz");
    assert_contains_text(harness.window(), "No matches");

    for _ in 0..10 {
        harness.key_tap(KeyCode::Backspace, Modifiers::empty());
    }
    assert_contains_text(harness.window(), "Hang Seng Index");
    assert_contains_text(harness.window(), "Nikkei 225");

    harness.click_a11y(accesskit::Role::CheckBox, "Hang Seng Index");
    assert_contains_text(harness.window(), "Added/Limit: 1/2");

    harness.click_a11y(accesskit::Role::TreeItem, "America");
    assert_contains_text(harness.window(), "S&P 500");
    assert_contains_text(harness.window(), "Nasdaq 100");
    assert_not_contains_text(harness.window(), "Hang Seng Index");

    harness.click_a11y(accesskit::Role::CheckBox, "S&P 500");
    assert_contains_text(harness.window(), "Added/Limit: 2/2");

    harness.click_a11y(accesskit::Role::CheckBox, "Nasdaq 100");
    assert_contains_text(harness.window(), "Added/Limit: 2/2");
    assert_contains_text(harness.window(), "Your current limit is 2 indices");
    assert_has_a11y_role(
        harness.window(),
        accesskit::Role::Alert,
        "Your current limit is 2 indices",
    );
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::CheckBox, "S&P 500");
    assert_contains_text(harness.window(), "Added/Limit: 1/2");
    assert_not_contains_text(harness.window(), "Your current limit is 2 indices");

    harness.click_a11y(accesskit::Role::CheckBox, "Nasdaq 100");
    assert_contains_text(harness.window(), "Added/Limit: 2/2");

    harness.click_a11y(accesskit::Role::Button, "OK");
    harness.pump_until(Duration::from_secs(5), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Dialog, "Choose indices").is_none()
            && h.visible_texts()
                .iter()
                .any(|t| t.contains("Hang Seng Index"))
    });

    assert_contains_text(harness.window(), "Nasdaq 100");
    let saved = harness
        .spy
        .last_saved_document()
        .expect("saving modal selection must mark config dirty");
    let saved_cfg = decode_saved_config(&saved).expect("decoded saved config");
    let saved_codes: Vec<&str> = saved_cfg
        .selection()
        .iter()
        .map(|s| s.topic.code())
        .collect();
    assert_eq!(saved_codes, vec!["HSI", "NDX"]);

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    assert_non_zero_area(harness.window(), pane_container);
    let pane_rect = harness.rect_of(pane_container);
    let img_before_quotes = harness.readback();
    assert_not_blank(&img_before_quotes);

    rig.push_quote("HSI", 215_000, 210_000, true, 10);
    rig.push_quote("NDX", 190_000, 195_000, false, 10);
    harness.pump_until(Duration::from_secs(5), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("2150.00")) && texts.iter().any(|t| t.contains("1900.00"))
    });
    assert_contains_text(harness.window(), "+50.00");
    assert_contains_text(harness.window(), "-50.00");
    assert_contains_text(harness.window(), "Market closed");
    assert_no_visible_text_overlap(harness.window());

    let hsi_node = find_node_by_text(harness.window(), "Hang Seng Index").expect("HSI title node");
    assert_contained_within(harness.window(), hsi_node.id, pane_container, 2.0);

    assert!(harness.pump_until_idle(120).idle);
    let img_after_quotes = harness.readback();
    assert_region_non_uniform(&img_after_quotes, pane_rect);
    assert_region_changed(&img_before_quotes, &img_after_quotes, pane_rect, 0.003);

    rig.push_quote("HSI", 216_000, 210_000, true, 20);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("2160.00"))
    });
    rig.push_quote("HSI", 200_000, 210_000, true, 15);
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "2160.00");
    assert!(harness.pump_until_idle(120).idle);

    let img_intl = harness.readback();
    harness.set_market_scheme(MarketColorScheme::Asia);
    assert!(harness.pump_until_idle(60).idle);
    let img_asia = harness.readback();
    assert_region_changed(&img_intl, &img_asia, pane_rect, 0.003);
    harness.set_market_scheme(MarketColorScheme::International);

    harness.set_reduce_motion(true);
    rig.push_quote("HSI", 217_000, 210_000, true, 30);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("2170.00"))
    });
    assert!(harness.pump_until_idle(12).idle);

    harness.click_a11y(accesskit::Role::Button, "Choose indices");
    harness.pump_until(Duration::from_secs(5), |h| {
        find_node_by_a11y(h.window(), accesskit::Role::Dialog, "Choose indices").is_some()
    });
    harness.key_tap(KeyCode::Escape, Modifiers::empty());
    harness.pump_frames(2, 16.6);
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Dialog, "Choose indices").is_none()
    );
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn grid_table_mode_toggle_config_dirty_and_table_virtual_wheel_scroll() {
    let manifest = large_manifest(24);
    let selection: Vec<SelectedMarketIndex> = (0..24)
        .map(|i| {
            selected(
                &format!("IDX{i:02}"),
                &format!("Global Index {i:02}"),
                &format!("全球指数 {i:02}"),
            )
        })
        .collect();
    let config =
        MarketIndicesConfig::new(selection, MarketIndicesDisplayMode::Grid).expect("valid");

    let (mut harness, rig) = spawn_harness(config, Ok(manifest), 30, true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Global Index 00"))
    });
    for i in 0..24 {
        let open = 10_000 + (i as u32) * 100;
        let last = if i % 2 == 0 { open + 150 } else { open - 120 };
        rig.push_quote(&format!("IDX{i:02}"), last, open, true, 100 + i as i64);
    }
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("101.50"))
    });
    assert!(harness.pump_until_idle(120).idle);

    let pane_container = harness
        .manager
        .stage()
        .pane_container(&harness.primary_pane)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_container);
    let img_grid = harness.readback();
    assert_no_visible_text_overlap(harness.window());

    harness.click_a11y(accesskit::Role::RadioButton, "Table");
    harness.pump_frames(3, 16.6);
    assert_has_a11y_role(harness.window(), accesskit::Role::Grid, "data grid");
    assert_has_a11y_role(harness.window(), accesskit::Role::Row, "row 0");
    assert_contains_text(harness.window(), "Index");
    assert_contains_text(harness.window(), "Latest");
    assert_contains_text(harness.window(), "Change");
    assert_contains_text(harness.window(), "Change %");
    assert_no_visible_text_overlap(harness.window());

    let saved = harness
        .spy
        .last_saved_document()
        .expect("switching to Table mode must mark config dirty");
    assert_eq!(
        decode_saved_config(&saved).expect("decoded config").mode(),
        MarketIndicesDisplayMode::Table
    );

    assert!(harness.pump_until_idle(60).idle);
    let img_table = harness.readback();
    assert_region_changed(&img_grid, &img_table, pane_rect, 0.02);

    harness.resize(1280.0, 320.0);
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "Global Index 23");

    let grid_node =
        find_node_by_a11y(harness.window(), accesskit::Role::Grid, "data grid").expect("grid node");
    let cx = grid_node.x + grid_node.width * 0.5;
    let cy = grid_node.y + grid_node.height * 0.5;
    harness.wheel_px(cx, cy, 0.0, 600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "Global Index 23");
    assert_no_visible_text_overlap(harness.window());

    harness.wheel_px(cx, cy, 0.0, -600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_not_contains_text(harness.window(), "Global Index 23");
    assert_contains_text(harness.window(), "Global Index 00");
    assert_no_visible_text_overlap(harness.window());
    assert_eq!(
        find_node_by_a11y(harness.window(), accesskit::Role::Grid, "data grid")
            .expect("persistent data grid")
            .id,
        grid_node.id
    );

    let grid_body_host = harness
        .window()
        .children(grid_node.id)
        .into_iter()
        .last()
        .expect("table body_host");
    let mut tbl_thumb = None;
    let mut tbl_hit = None;
    for c in harness.window().children(grid_body_host) {
        let m = harness.window().node_motion(c);
        if let Some(r) = m.rect_override()
            && r[2] > 0.5
            && r[3] > 0.5
        {
            if m.opacity.is_some() {
                tbl_thumb = Some(r);
            } else {
                tbl_hit = Some(r);
            }
        }
    }
    let tbl_tr = tbl_thumb.expect("market_indices table 3px thumb");
    let tbl_hr = tbl_hit.expect("market_indices table hit target");
    assert!(
        (tbl_tr[2] - 3.0).abs() < 0.2,
        "rest thumb width must be 3px"
    );
    harness.drag(
        (tbl_hr[0] + tbl_hr[2] * 0.5, tbl_hr[1] + tbl_hr[3] * 0.5),
        (
            tbl_hr[0] + tbl_hr[2] * 0.5,
            tbl_hr[1] + tbl_hr[3] * 0.5 + 240.0,
        ),
        6,
    );
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "Global Index 23");
    assert_eq!(
        find_node_by_a11y(harness.window(), accesskit::Role::Grid, "data grid")
            .expect("persistent data grid after thumb drag")
            .id,
        grid_node.id
    );

    harness.resize(1280.0, 800.0);
    harness.click_a11y(accesskit::Role::RadioButton, "Grid");
    harness.pump_frames(3, 16.6);
    let saved_grid = harness
        .spy
        .last_saved_document()
        .expect("switching back to Grid mode must mark config dirty");
    assert_eq!(
        decode_saved_config(&saved_grid)
            .expect("decoded config")
            .mode(),
        MarketIndicesDisplayMode::Grid
    );

    harness.resize(420.0, 320.0);
    harness.pump_frames(3, 16.6);
    let card_list = find_node_by_a11y(harness.window(), accesskit::Role::List, "Market Indices")
        .expect("grid virtual list");
    let mut grid_thumb = None;
    let mut grid_hit = None;
    for c in harness.window().children(card_list.id) {
        let m = harness.window().node_motion(c);
        if let Some(r) = m.rect_override()
            && r[2] > 0.5
            && r[3] > 0.5
        {
            if m.opacity.is_some() {
                grid_thumb = Some(r);
            } else {
                grid_hit = Some(r);
            }
        }
    }
    let gr_tr = grid_thumb.expect("market_indices card list 3px thumb");
    let gr_hr = grid_hit.expect("market_indices card list hit target");
    assert!((gr_tr[2] - 3.0).abs() < 0.2, "rest thumb width must be 3px");
    harness.drag(
        (gr_hr[0] + gr_hr[2] * 0.5, gr_hr[1] + gr_hr[3] * 0.5),
        (gr_hr[0] + gr_hr[2] * 0.5, gr_hr[1] + gr_hr[3] * 0.5 + 240.0),
        6,
    );
    harness.pump_frames(4, 16.6);
    assert_contains_text(harness.window(), "Global Index 23");
    assert_eq!(
        find_node_by_a11y(harness.window(), accesskit::Role::List, "Market Indices")
            .expect("persistent card list after thumb drag")
            .id,
        card_list.id
    );
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn rpc_error_stream_error_entitlement_selector_error_and_retry_recovery() {
    let config = MarketIndicesConfig::new(
        vec![selected("HSI", "Hang Seng Index", "恒生指数")],
        MarketIndicesDisplayMode::Grid,
    )
    .expect("valid");

    let (mut harness, rig) = spawn_harness(config, Err(KytrixError::UpstreamUnavailable), 2, true);
    let expected_upstream = harness
        .host
        .language
        .text(KytrixError::UpstreamUnavailable.i18n_key());

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains(expected_upstream.as_str()))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_manifest(Err(KytrixError::EntitlementRequired));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_not_contains_text(harness.window(), "Hang Seng Index");

    rig.set_manifest(Ok(sample_manifest()));
    rig.set_subscribe_error(Some(KytrixError::TopicLimitExceeded));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Your current limit is 2 indices"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_subscribe_error(Some(KytrixError::EntitlementRequired));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });

    rig.set_subscribe_error(None);
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Hang Seng Index"))
    });
    rig.push_quote("HSI", 210_000, 209_000, true, 50);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("2100.00"))
    });
    assert_not_contains_text(harness.window(), "not entitled");
    assert_no_visible_text_overlap(harness.window());

    rig.set_manifest(Err(KytrixError::UpstreamUnavailable));
    harness.click_a11y(accesskit::Role::Button, "Choose indices");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Could not load index manifest"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_manifest(Ok(sample_manifest()));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("Nikkei 225"))
    });
    harness.click_a11y(accesskit::Role::Button, "Cancel");
    harness.pump_frames(15, 16.6);
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Dialog, "Choose indices").is_none()
    );
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn locale_warm_cache_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<MarketIndicesWidget>()
        .expect("register market_indices");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let cfg = MarketIndicesConfig::new(
        vec![
            selected("HSI", "Hang Seng Index", "恒生指数"),
            selected("SPX", "S&P 500", "标普 500"),
        ],
        MarketIndicesDisplayMode::Grid,
    )
    .expect("valid");
    let encoded_cfg = VersionedWidgetConfig::encode(&cfg).expect("encode config");

    let document = WorkspacesDocument {
        schema_version: WORKSPACES_SCHEMA_VERSION,
        active: Some(ws_a.clone()),
        entries: vec![
            WorkspaceEntry {
                id: ws_a.clone(),
                name: SmolStr::new_static("Indices"),
                layout: WorkspaceLayout::Pane {
                    pane: PaneSpec {
                        id: pane_a.clone(),
                        content: PaneContentSpec::Widget {
                            widget_id: SmolStr::new_static("kytrix.market_indices"),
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
            let source = Arc::new(TestSource::new(Ok(sample_manifest()), 5, None));
            let user_id = SmolStr::new_static("test-user-01");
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
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Hang Seng Index"))
    });
    rig.push_quote("HSI", 215_500, 210_000, true, 100);
    rig.push_quote("SPX", 542_000, 545_000, true, 100);
    harness.pump_until(Duration::from_secs(5), |h| {
        let texts = h.visible_texts();
        texts.iter().any(|t| t.contains("2155.00")) && texts.iter().any(|t| t.contains("5420.00"))
    });
    assert!(harness.pump_until_idle(120).idle);

    harness.set_language(Locale::ZhCn);
    assert_contains_text(harness.window(), "恒生指数");
    assert_contains_text(harness.window(), "标普 500");
    assert_contains_text(harness.window(), "网格");
    assert_contains_text(harness.window(), "表格");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "选择指数");
    assert_no_visible_text_overlap(harness.window());

    harness.resize(420.0, 340.0);
    assert_no_visible_text_overlap(harness.window());
    assert_not_blank(&harness.readback());
    harness.resize(1280.0, 800.0);

    harness.set_language(Locale::En);
    assert_contains_text(harness.window(), "Hang Seng Index");
    assert_contains_text(harness.window(), "S&P 500");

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
    assert_not_contains_text(harness.window(), "2155.00");

    rig.set_manifest(Err(KytrixError::UpstreamUnavailable));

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
    assert_contains_text(harness.window(), "Hang Seng Index");
    assert_contains_text(harness.window(), "2155.00");
    assert_contains_text(harness.window(), "5420.00");

    rig.set_manifest(Ok(sample_manifest()));
    harness.pump_frames(4, 16.6);
    if find_node_by_a11y(harness.window(), accesskit::Role::Button, "Retry").is_some() {
        harness.click_a11y(accesskit::Role::Button, "Retry");
        harness.pump_until(Duration::from_secs(5), |h| {
            find_node_by_a11y(h.window(), accesskit::Role::Button, "Retry").is_none()
        });
    }

    harness.run_standard_ui_gates();

    let pane_node = harness
        .manager
        .stage()
        .pane_container(&pane_a)
        .expect("pane container");
    let pane_rect = harness.rect_of(pane_node);
    assert_region_non_uniform(&harness.readback(), pane_rect);

    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn missing_connector_reports_unavailable_and_recovers_when_injected() {
    let config = MarketIndicesConfig::new(
        vec![selected("HSI", "Hang Seng Index", "恒生指数")],
        MarketIndicesDisplayMode::Grid,
    )
    .expect("valid");
    let mut harness = WidgetHarness::for_widget::<MarketIndicesWidget>(
        i18n_locales::catalog::embedded(),
        config,
        |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        },
    );

    assert_contains_text(harness.window(), "The Kytrix service connector is closed");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let source = Arc::new(TestSource::new(Ok(sample_manifest()), 5, None));
    harness
        .host
        .services
        .insert::<dyn KytrixDataSource>(Arc::clone(&source) as Arc<dyn KytrixDataSource>);
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Hang Seng Index"))
    });
    source.push_quote("HSI", 220_000, 218_000, true, 100);
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("2200.00"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
}

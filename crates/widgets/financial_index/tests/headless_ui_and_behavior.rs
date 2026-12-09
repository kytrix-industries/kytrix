use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use app_config::{
    widget::{VersionedWidgetConfig, WidgetConfig, WidgetConfigSchemaVersion},
    workspace::{
        PaneContentSpec, PaneSpec, WORKSPACES_SCHEMA_VERSION, WorkspaceEntry, WorkspaceId,
        WorkspaceLayout, WorkspacesDocument,
    },
};
use financial_index::{
    FinancialIndexConfig, FinancialIndexDataError, FinancialIndexDirection,
    FinancialIndexDisplayMode, FinancialIndexInvalidReason, FinancialIndexQuote,
    FinancialIndexWidget, LocalizedFinancialIndexName, MAX_MANIFEST_CATEGORIES, MAX_NAME_CHARS,
    MAX_SELECTED_INDICES, SelectedFinancialIndex,
    model::{
        format_percent, format_price, format_signed_cents, normalize_selection, prepare_catalog,
        reconcile_selection, strip_paragraph_markup,
    },
    ui::grid_columns,
};
use i18n::language::codes::LanguageCode;
use kytrix_proto::{event as proto_event, types::v1 as proto_types};
use kytrix_service_provider::service::{
    connector::KytrixServiceConnector,
    engine::{ErrorCode, FinancialIndexEvent, FinancialIndexTopic},
    fake_server::{FakeKytrixServer, FakeServiceState},
};
use smol_str::SmolStr;
use ui_core::{
    event::{KeyCode, Modifiers},
    headless::HeadlessBackend,
    math::{LogicalSize, px},
};
use ui_kit::theme::MarketColorScheme;
use widget::{
    prelude::*,
    test_support::{
        WidgetTestHarness, assert_contained_within, assert_contains_text, assert_has_a11y_role,
        assert_no_visible_text_overlap, assert_non_zero_area, assert_not_blank,
        assert_not_contains_text, assert_region_changed, assert_region_non_uniform,
        find_node_by_a11y, find_node_by_text,
    },
};

fn topic(code: &str) -> FinancialIndexTopic {
    FinancialIndexTopic::from_code(code).expect("valid test topic")
}

fn wire_name(en: &str, zh: &str) -> Option<proto_types::FinancialIndexLocalizedName> {
    Some(proto_types::FinancialIndexLocalizedName {
        en: en.to_owned(),
        zh: zh.to_owned(),
    })
}

fn selected(code: &str, en: &str, zh: &str) -> SelectedFinancialIndex {
    SelectedFinancialIndex {
        topic: topic(code),
        name: LocalizedFinancialIndexName::new(SmolStr::new(en), SmolStr::new(zh))
            .expect("valid test localized name"),
    }
}

fn sample_manifest() -> proto_types::FinancialIndices {
    proto_types::FinancialIndices {
        categories: vec![
            proto_types::FinancialIndexCategory {
                code: "asia".to_owned(),
                name: wire_name("Asia", "亚洲"),
            },
            proto_types::FinancialIndexCategory {
                code: "america".to_owned(),
                name: wire_name("America", "美洲"),
            },
        ],
        indices: vec![
            proto_types::FinancialIndexDefinition {
                code: "HSI".to_owned(),
                category: "asia".to_owned(),
                name: wire_name("Hang Seng Index", "恒生指数"),
                request_code: ".HSI".to_owned(),
            },
            proto_types::FinancialIndexDefinition {
                code: "N225".to_owned(),
                category: "asia".to_owned(),
                name: wire_name("Nikkei 225", "日经 225"),
                request_code: ".N225".to_owned(),
            },
            proto_types::FinancialIndexDefinition {
                code: "SPX".to_owned(),
                category: "america".to_owned(),
                name: wire_name("S&P 500", "标普 500"),
                request_code: ".SPX".to_owned(),
            },
            proto_types::FinancialIndexDefinition {
                code: "NDX".to_owned(),
                category: "america".to_owned(),
                name: wire_name("Nasdaq 100", "纳斯达克 100"),
                request_code: ".NDX".to_owned(),
            },
        ],
    }
}

fn large_manifest(count: usize) -> proto_types::FinancialIndices {
    let mut indices = Vec::with_capacity(count);
    for idx in 0..count {
        indices.push(proto_types::FinancialIndexDefinition {
            code: format!("IDX{idx:02}"),
            category: "global".to_owned(),
            name: wire_name(
                &format!("Global Index {idx:02}"),
                &format!("全球指数 {idx:02}"),
            ),
            request_code: format!(".IDX{idx:02}"),
        });
    }
    proto_types::FinancialIndices {
        categories: vec![proto_types::FinancialIndexCategory {
            code: "global".to_owned(),
            name: wire_name("Global", "全球"),
        }],
        indices,
    }
}

fn quote_event(
    code: &str,
    last_price: u32,
    open_price: u32,
    is_trading: bool,
    timestamp: i64,
) -> proto_event::Event {
    proto_event::Event::FinancialIndex(proto_types::FinancialIndex {
        code: code.to_owned(),
        last_price,
        open_price,
        high_price: last_price.max(open_price),
        low_price: last_price.min(open_price),
        close_price: open_price,
        is_trading,
        timestamp,
    })
}

struct TestRig {
    server: Arc<FakeKytrixServer>,
    user_id: SmolStr,
}

impl TestRig {
    fn set_manifest(&self, result: Result<proto_types::FinancialIndices, ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .financial_indices = result;
    }

    fn set_subscribe_error(&self, error: Option<ErrorCode>) {
        self.server
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .subscribe_error = error;
    }

    fn push_quote(
        &self,
        code: &str,
        last_price: u32,
        open_price: u32,
        is_trading: bool,
        timestamp: i64,
    ) {
        self.server.push_event(quote_event(
            code, last_price, open_price, is_trading, timestamp,
        ));
    }
}

fn spawn_harness(
    config: FinancialIndexConfig,
    state: FakeServiceState,
    signed_in: bool,
) -> (WidgetTestHarness, TestRig) {
    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let harness =
        WidgetTestHarness::for_widget::<FinancialIndexWidget>(config, move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(rt, state));
            let (connector, user_id) =
                KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
            services.insert(Arc::new(connector));
            if signed_in {
                host.account.set(Some(user_id.clone()));
            }
            *rig_init.lock().expect("rig slot") = Some(TestRig { server, user_id });
        });
    let rig = rig_slot
        .lock()
        .expect("rig slot")
        .take()
        .expect("test rig initialized");
    (harness, rig)
}

fn decode_saved_config(doc: &WorkspacesDocument) -> Option<FinancialIndexConfig> {
    let entry = doc.entries.first()?;
    let WorkspaceLayout::Pane { pane } = &entry.layout else {
        return None;
    };
    let PaneContentSpec::Widget { config, .. } = &pane.content else {
        return None;
    };
    config
        .as_ref()
        .map(|encoded| encoded.clone().decode::<FinancialIndexConfig>())
}

fn set_market_scheme(harness: &mut WidgetTestHarness, scheme: MarketColorScheme) {
    {
        let (window, reactive) = harness
            .headless
            .app
            .window_and_reactive_mut(harness.win)
            .expect("window");
        let mut cfg = harness.host.theme.get_untracked(reactive).config;
        cfg.market_scheme = scheme;
        harness.host.theme.set_config(reactive, cfg);
        harness
            .manager
            .refresh_theme_or_locale(window, reactive, &harness.host);
    }
    harness.pump_frame(16.6);
}

#[test]
fn config_validation_descriptor_catalog_and_formatting() {
    assert_eq!(
        FinancialIndexWidget::DESCRIPTOR.id.as_str(),
        "kytrix.financial_index"
    );
    assert_eq!(
        FinancialIndexWidget::DESCRIPTOR.display_name_key,
        "widget.names.financial_index"
    );
    assert_eq!(
        FinancialIndexWidget::DESCRIPTOR.description_key,
        Some("widget.descriptions.financial_index")
    );
    assert_eq!(
        FinancialIndexWidget::DESCRIPTOR.category,
        WidgetCategory::Market
    );
    assert_eq!(
        FinancialIndexWidget::DESCRIPTOR.instrument_role,
        InstrumentRole::None
    );
    assert_eq!(
        FinancialIndexConfig::SCHEMA_VERSION,
        WidgetConfigSchemaVersion::V1
    );

    let dedup_cfg = FinancialIndexConfig::new(
        vec![
            selected("SPX", "S&P 500", "标普 500"),
            selected("HSI", "Hang Seng Index", "恒生指数"),
            selected("SPX", "S&P 500", "标普 500"),
        ],
        FinancialIndexDisplayMode::Table,
    )
    .expect("dedup config should validate");
    assert_eq!(dedup_cfg.selection().len(), 2);
    assert_eq!(dedup_cfg.selection()[0].topic.code(), "SPX");
    assert_eq!(dedup_cfg.selection()[1].topic.code(), "HSI");
    assert_eq!(dedup_cfg.mode(), FinancialIndexDisplayMode::Table);

    let encoded = VersionedWidgetConfig::encode(&dedup_cfg).expect("encode config");
    assert_eq!(encoded.schema_version(), WidgetConfigSchemaVersion::V1);
    assert_eq!(encoded.decode::<FinancialIndexConfig>(), dedup_cfg);

    let json = serde_json::to_string(&dedup_cfg).expect("serialize config");
    assert!(json.contains("\"selection\""));
    assert!(json.contains("\"mode\":\"Table\""));
    let parsed: FinancialIndexConfig = serde_json::from_str(&json).expect("deserialize config");
    assert_eq!(parsed, dedup_cfg);

    let at_cap: Vec<SelectedFinancialIndex> = (0..MAX_SELECTED_INDICES)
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
        Err(FinancialIndexDataError::SelectionCapacity {
            limit: MAX_SELECTED_INDICES,
        })
    );
    assert!(
        serde_json::from_str::<FinancialIndexConfig>(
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
        Err(FinancialIndexDataError::Invalid(
            FinancialIndexInvalidReason::DuplicateFinancialIndex { code }
        )) if code == "HSI"
    ));

    let mut unknown_cat = sample_manifest();
    unknown_cat.indices[0].category = "unknown".to_owned();
    assert!(matches!(
        prepare_catalog(unknown_cat),
        Err(FinancialIndexDataError::Invalid(
            FinancialIndexInvalidReason::UnknownCategory { .. }
        ))
    ));

    let mut overlong_name = sample_manifest();
    overlong_name.indices[0].name = wire_name(&"x".repeat(MAX_NAME_CHARS + 1), "有效");
    assert!(matches!(
        prepare_catalog(overlong_name),
        Err(FinancialIndexDataError::Invalid(
            FinancialIndexInvalidReason::NameFormat
        ))
    ));

    let too_many_cats = proto_types::FinancialIndices {
        categories: (0..=MAX_MANIFEST_CATEGORIES)
            .map(|i| proto_types::FinancialIndexCategory {
                code: format!("c{i}"),
                name: wire_name("Cat", "分类"),
            })
            .collect(),
        indices: Vec::new(),
    };
    assert_eq!(
        prepare_catalog(too_many_cats),
        Err(FinancialIndexDataError::ManifestCapacity {
            limit: MAX_MANIFEST_CATEGORIES,
        })
    );

    let event = FinancialIndexEvent {
        topic: topic("HSI"),
        last_price: 21_050,
        open_price: 20_000,
        high_price: 21_200,
        low_price: 19_900,
        close_price: 20_000,
        is_trading: true,
        timestamp: 100,
    };
    let quote = FinancialIndexQuote::from_event(&event);
    assert_eq!(quote.change(), 1_050);
    assert_eq!(quote.direction(), FinancialIndexDirection::Up);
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

#[test]
fn signed_out_to_sign_in_reconciles_manifest_and_prunes_delisted_indices() {
    let config = FinancialIndexConfig::new(
        vec![
            selected("HSI", "Hang Seng Index", "恒生指数"),
            selected("DELISTED", "Removed Index", "已下架指数"),
        ],
        FinancialIndexDisplayMode::Grid,
    )
    .expect("valid initial config");
    let state = FakeServiceState {
        financial_indices: Ok(sample_manifest()),
        financial_index_limit: 5,
        ..FakeServiceState::default()
    };

    let (mut harness, rig) = spawn_harness(config, state, false);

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
    let state = FakeServiceState {
        financial_indices: Ok(sample_manifest()),
        financial_index_limit: 2,
        ..FakeServiceState::default()
    };

    let (mut harness, rig) = spawn_harness(FinancialIndexConfig::default(), state, true);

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
    set_market_scheme(&mut harness, MarketColorScheme::Asia);
    assert!(harness.pump_until_idle(60).idle);
    let img_asia = harness.readback();
    assert_region_changed(&img_intl, &img_asia, pane_rect, 0.003);
    set_market_scheme(&mut harness, MarketColorScheme::International);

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
    let selection: Vec<SelectedFinancialIndex> = (0..24)
        .map(|i| {
            selected(
                &format!("IDX{i:02}"),
                &format!("Global Index {i:02}"),
                &format!("全球指数 {i:02}"),
            )
        })
        .collect();
    let config =
        FinancialIndexConfig::new(selection, FinancialIndexDisplayMode::Grid).expect("valid");
    let state = FakeServiceState {
        financial_indices: Ok(manifest),
        financial_index_limit: 30,
        ..FakeServiceState::default()
    };

    let (mut harness, rig) = spawn_harness(config, state, true);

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

    harness.click_a11y(accesskit::Role::Button, "Table");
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
        FinancialIndexDisplayMode::Table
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
    harness.wheel_px(cx, cy, 0.0, -600.0, Modifiers::empty());
    harness.pump_frames(3, 16.6);
    assert_contains_text(harness.window(), "Global Index 23");
    assert_no_visible_text_overlap(harness.window());

    harness.resize(1280.0, 800.0);
    harness.click_a11y(accesskit::Role::Button, "Grid");
    harness.pump_frames(3, 16.6);
    let saved_grid = harness
        .spy
        .last_saved_document()
        .expect("switching back to Grid mode must mark config dirty");
    assert_eq!(
        decode_saved_config(&saved_grid)
            .expect("decoded config")
            .mode(),
        FinancialIndexDisplayMode::Grid
    );
    assert!(harness.pump_until_idle(60).idle);
}

#[test]
fn rpc_error_stream_error_entitlement_selector_error_and_retry_recovery() {
    let config = FinancialIndexConfig::new(
        vec![selected("HSI", "Hang Seng Index", "恒生指数")],
        FinancialIndexDisplayMode::Grid,
    )
    .expect("valid");
    let state = FakeServiceState {
        financial_indices: Err(ErrorCode::UpstreamUnavailable),
        financial_index_limit: 2,
        ..FakeServiceState::default()
    };

    let (mut harness, rig) = spawn_harness(config, state, true);

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The upstream service is unavailable"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");
    assert_no_visible_text_overlap(harness.window());

    rig.set_manifest(Err(ErrorCode::EntitlementRequired));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("The current account is not entitled to this feature"))
    });
    assert_not_contains_text(harness.window(), "Hang Seng Index");

    rig.set_manifest(Ok(sample_manifest()));
    rig.set_subscribe_error(Some(ErrorCode::FinancialIndexTopicLimitExceeded));
    harness.click_a11y(accesskit::Role::Button, "Retry");
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Your current limit is 2 indices"))
    });
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    rig.set_subscribe_error(Some(ErrorCode::EntitlementRequired));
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

    rig.set_manifest(Err(ErrorCode::UpstreamUnavailable));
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
    harness.pump_frames(2, 16.6);
    assert!(
        find_node_by_a11y(harness.window(), accesskit::Role::Dialog, "Choose indices").is_none()
    );
    assert!(harness.pump_until_idle(120).idle);
}

#[test]
fn locale_warm_cache_resize_and_standard_ui_gates() {
    let mut registry = WidgetRegistry::new();
    registry
        .register_widget::<FinancialIndexWidget>()
        .expect("register financial_index");

    let ws_a = WorkspaceId::generate();
    let ws_b = WorkspaceId::generate();
    let pane_a = PaneId::generate();
    let cfg = FinancialIndexConfig::new(
        vec![
            selected("HSI", "Hang Seng Index", "恒生指数"),
            selected("SPX", "S&P 500", "标普 500"),
        ],
        FinancialIndexDisplayMode::Grid,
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
                            widget_id: SmolStr::new_static("kytrix.financial_index"),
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

    let rig_slot: Arc<Mutex<Option<TestRig>>> = Arc::new(Mutex::new(None));
    let rig_init = Arc::clone(&rig_slot);
    let mut harness = WidgetTestHarness::for_workspace(
        registry,
        document,
        LogicalSize::new(px(1280.0), px(800.0)),
        HeadlessBackend::CpuReference,
        move |rt, services, host| {
            let server = Arc::new(FakeKytrixServer::spawn_on(
                rt,
                FakeServiceState {
                    financial_indices: Ok(sample_manifest()),
                    financial_index_limit: 5,
                    ..FakeServiceState::default()
                },
            ));
            let (connector, user_id) =
                KytrixServiceConnector::spawn_for_test_server(rt, server.url.clone());
            services.insert(Arc::new(connector));
            host.account.set(Some(user_id.clone()));
            *rig_init.lock().expect("rig slot") = Some(TestRig { server, user_id });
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

    harness.set_language(LanguageCode::ZhCn);
    assert_contains_text(harness.window(), "金融指数");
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

    harness.set_language(LanguageCode::En);
    assert_contains_text(harness.window(), "Hang Seng Index");
    assert_contains_text(harness.window(), "S&P 500");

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
    assert_not_contains_text(harness.window(), "2155.00");

    rig.set_manifest(Err(ErrorCode::UpstreamUnavailable));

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
    let config = FinancialIndexConfig::new(
        vec![selected("HSI", "Hang Seng Index", "恒生指数")],
        FinancialIndexDisplayMode::Grid,
    )
    .expect("valid");
    let mut harness =
        WidgetTestHarness::for_widget::<FinancialIndexWidget>(config, |_rt, _services, host| {
            host.account.set(Some(SmolStr::new_static("offline-user")));
        });

    assert_contains_text(harness.window(), "The Kytrix service connector is closed");
    assert_has_a11y_role(harness.window(), accesskit::Role::Button, "Retry");

    let server = FakeKytrixServer::spawn_on(
        harness.runtime.handle(),
        FakeServiceState {
            financial_indices: Ok(sample_manifest()),
            financial_index_limit: 5,
            ..FakeServiceState::default()
        },
    );
    let (connector, _) =
        KytrixServiceConnector::spawn_for_test_server(harness.runtime.handle(), server.url.clone());
    harness.host.services.insert(Arc::new(connector));
    harness.click_a11y(accesskit::Role::Button, "Retry");

    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts()
            .iter()
            .any(|t| t.contains("Hang Seng Index"))
    });
    server.push_event(quote_event("HSI", 220_000, 218_000, true, 100));
    harness.pump_until(Duration::from_secs(5), |h| {
        h.visible_texts().iter().any(|t| t.contains("2200.00"))
    });
    assert_no_visible_text_overlap(harness.window());
    assert!(harness.pump_until_idle(120).idle);
    drop(server);
}

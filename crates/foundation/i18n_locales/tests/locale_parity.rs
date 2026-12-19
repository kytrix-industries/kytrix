use std::{fmt::Display, sync::Arc, time::Instant};

use i18n::{catalog::I18n, locale::Locale};
use i18n_locales::catalog::embedded;

#[test]
fn embedded_locales_have_complete_key_and_placeholder_parity() {
    let t0 = Instant::now();
    let catalog = embedded();
    let first_init_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
    let catalog_second = embedded();
    assert!(Arc::ptr_eq(&catalog, &catalog_second));
    if !cfg!(debug_assertions) {
        assert!(
            first_init_us < 500.0,
            "embedded() static init regressed: {first_init_us:.2}us"
        );
    }
    let en_keys = catalog.keys(Locale::En);
    let zh_keys = catalog.keys(Locale::ZhCn);
    assert!(!en_keys.is_empty());
    assert_eq!(
        en_keys, zh_keys,
        "en.yaml and zh-CN.yaml must contain identical key sets"
    );

    for pair in en_keys.windows(2) {
        assert!(
            pair[0] < pair[1],
            "static catalog keys must be strictly sorted and unique: `{}` vs `{}`",
            pair[0],
            pair[1]
        );
    }

    for key in &en_keys {
        let key_str = key.as_str();
        let en_params = catalog
            .placeholders(Locale::En, key_str)
            .expect("en key exists");
        let zh_params = catalog
            .placeholders(Locale::ZhCn, key_str)
            .expect("zh-CN key exists");

        if key_str == "widget.prediction_market.date.clock" {
            assert_eq!(
                en_params.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                vec!["hour12", "meridiem", "minute"]
            );
            assert_eq!(
                zh_params.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                vec!["hour24", "minute"]
            );
        } else {
            assert_eq!(
                en_params, zh_params,
                "placeholder mismatch for key `{key_str}`"
            );
        }

        for (locale, params) in [(Locale::En, &en_params), (Locale::ZhCn, &zh_params)] {
            let plain = catalog
                .try_text(locale, key_str)
                .unwrap_or_else(|| panic!("missing text for `{key_str}` in {locale:?}"));
            if params.is_empty() {
                assert!(
                    !plain.trim().is_empty(),
                    "empty static translation for `{key_str}` in {locale:?}"
                );
            } else {
                let dummy = "KYTRIX_ARG";
                let args: Vec<(&str, &dyn Display)> = params
                    .iter()
                    .map(|p| (p.as_str(), &dummy as &dyn Display))
                    .collect();
                let formatted = catalog
                    .try_format(locale, key_str, &args)
                    .unwrap_or_else(|| panic!("missing format for `{key_str}` in {locale:?}"));
                assert!(
                    !formatted.trim().is_empty(),
                    "empty formatted translation for `{key_str}` in {locale:?}"
                );
                assert!(
                    formatted.contains(dummy),
                    "placeholder substitution failed for `{key_str}` in {locale:?}: `{formatted}`"
                );
            }
        }
    }

    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.drag_handle")
            .as_deref(),
        Some("拖动面板")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.drag_handle")
            .as_deref(),
        Some("Drag pane")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.follow_group")
            .as_deref(),
        Some("跟随分组")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.follow_group")
            .as_deref(),
        Some("Follow Group")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.follow_none")
            .as_deref(),
        Some("无分组")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.follow_none")
            .as_deref(),
        Some("None")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.split_keep_left")
            .as_deref(),
        Some("横向拆分并停留在左侧")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.split_keep_right")
            .as_deref(),
        Some("横向拆分并停留在右侧")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.split_keep_top")
            .as_deref(),
        Some("纵向拆分并停留在上方")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.split_keep_bottom")
            .as_deref(),
        Some("纵向拆分并停留在下方")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.split_keep_left")
            .as_deref(),
        Some("Split horizontally, stay left")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.split_keep_right")
            .as_deref(),
        Some("Split horizontally, stay right")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.split_keep_top")
            .as_deref(),
        Some("Split vertically, stay top")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.split_keep_bottom")
            .as_deref(),
        Some("Split vertically, stay bottom")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.add_tab")
            .as_deref(),
        Some("添加标的标签")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.add_tab")
            .as_deref(),
        Some("Add instrument tab")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.sash_snap_hint")
            .as_deref(),
        Some("按住开启比例吸附")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.sash_snap_hint")
            .as_deref(),
        Some("Hold to snap ratios")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.sash_snap_active")
            .as_deref(),
        Some("已开启比例吸附")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.sash_snap_active")
            .as_deref(),
        Some("Ratio snap active")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "window.pane.select_instrument")
            .as_deref(),
        Some("选择标的")
    );
    assert_eq!(
        catalog
            .try_text(Locale::En, "window.pane.select_instrument")
            .as_deref(),
        Some("Select instrument")
    );
    assert_eq!(
        catalog.try_text(Locale::ZhCn, "widget.tab.new").as_deref(),
        Some("新标签页")
    );
    assert_eq!(
        catalog.try_text(Locale::En, "widget.tab.new").as_deref(),
        Some("New tab")
    );
    for key in [
        "common.market_not_loaded",
        "widget.hyperliquid_wallet.empty_addresses",
        "widget.market_trades.select_instrument_prompt",
        "widget.order_book.select_instrument_prompt",
        "widget.perpetual_metrics.select_instrument_prompt",
    ] {
        let en = catalog.try_text(Locale::En, key).expect("en prompt");
        let zh = catalog.try_text(Locale::ZhCn, key).expect("zh prompt");
        let en_lower = en.to_lowercase();
        assert!(
            !en_lower.contains("top left") && !en_lower.contains("top-left"),
            "stale en {key}: {en}"
        );
        assert!(!zh.contains("左上角"), "stale zh {key}: {zh}");
    }

    for removed_key in [
        "shell.connection_center.connected_summary",
        "shell.selector.unloaded_market",
        "shell.venues.title",
        "shell.venues.loaded_count",
        "shell.venues.load",
        "shell.venues.reload",
        "shell.venues.loading",
        "shell.venues.failed",
        "shell.venues.credentials_needed",
        "shell.venues.configure_credentials",
        "shell.settings.copy_address",
        "shell.settings.copied",
        "window.account.authorization_complete",
        "window.account.authorization_complete_message",
        "window.account.authorized_wallet",
        "error.kytrix.financial_index_topic_limit",
        "error.kytrix.server_index_limit",
    ] {
        assert!(
            catalog.try_text(Locale::En, removed_key).is_none(),
            "obsolete en key still present: {removed_key}"
        );
        assert!(
            catalog.try_text(Locale::ZhCn, removed_key).is_none(),
            "obsolete zh key still present: {removed_key}"
        );
    }

    for static_key in [
        "shell.settings.linked_accounts",
        "shell.settings.no_linked_accounts",
        "shell.settings.oauth_providers.google",
        "shell.settings.oauth_providers.github",
        "shell.settings.oauth_providers.microsoft",
        "shell.settings.oauth_providers.telegram",
        "shell.settings.oauth_providers.discord",
        "shell.settings.oauth_providers.x",
        "shell.settings.features.news.name",
        "shell.settings.features.news.desc",
        "shell.settings.features.crypto_etf.name",
        "shell.settings.features.crypto_etf.desc",
        "shell.settings.features.economic_calendar.name",
        "shell.settings.features.economic_calendar.desc",
        "shell.settings.features.fear_and_greed.name",
        "shell.settings.features.fear_and_greed.desc",
        "shell.settings.features.pentagon_pizza_index.name",
        "shell.settings.features.pentagon_pizza_index.desc",
        "shell.settings.features.shipping_chokepoints.name",
        "shell.settings.features.shipping_chokepoints.desc",
        "shell.settings.features.market_indices.name",
        "shell.settings.features.market_indices.desc",
        "shell.settings.features.ethereum_wallet.name",
        "shell.settings.features.ethereum_wallet.desc",
        "shell.settings.features.solana_wallet.name",
        "shell.settings.features.solana_wallet.desc",
        "shell.settings.features.x_feed.name",
        "shell.settings.features.x_feed.desc",
        "widget.economic_calendar.actual",
        "widget.economic_calendar.forecast",
        "widget.economic_calendar.previous",
        "error.kytrix.conflict",
        "error.kytrix.entitlement_required",
        "error.kytrix.internal",
        "error.kytrix.invalid_argument",
        "error.kytrix.mutation_unknown",
        "error.kytrix.not_found",
        "error.kytrix.protected_account",
        "error.kytrix.quota_exceeded",
        "error.kytrix.rate_limit",
        "error.kytrix.server_conflict",
        "error.kytrix.server_internal",
        "error.kytrix.server_unauthorized",
        "error.kytrix.unauthorized",
        "error.kytrix.upstream_unavailable",
        "shell.connection_center.title",
        "shell.connection_center.section_venues",
        "shell.connection_center.section_system",
        "shell.connection_center.kytrix_cloud",
        "shell.connection_center.connect",
        "shell.connection_center.disconnect",
        "shell.connection_center.refresh",
        "shell.connection_center.cancel",
        "shell.connection_center.retry",
        "shell.connection_center.configure_credentials",
        "shell.connection_center.open_network_settings",
        "shell.connection_center.open_venue_settings",
        "shell.connection_center.probe_scope",
        "shell.connection_center.status_connected",
        "shell.connection_center.status_connecting",
        "shell.connection_center.status_disconnected",
        "shell.connection_center.status_failed",
        "shell.connection_center.credentials_required",
        "shell.connection_center.rtt_pending",
        "shell.selector.configure_credentials",
        "shell.selector.network_settings",
        "shell.selector.route_direct",
        "shell.selector.route_system",
        "shell.selector.all_disconnected_title",
        "shell.selector.all_disconnected_hint",
        "shell.selector.prediction_scope_all",
        "shell.selector.search_events_placeholder",
        "shell.selector.translate_events",
        "shell.selector.translating_events",
        "widget.common.switch_instrument",
        "widget.common.open_connections",
        "widget.common.no_venue_connected_title",
        "widget.common.no_venue_connected_desc",
        "widget.common.select_event",
        "shell.credentials.longbridge_title",
        "shell.credentials.save_and_connect",
    ] {
        for locale in Locale::ALL {
            assert!(
                catalog.try_text(locale, static_key).is_some(),
                "missing static key `{static_key}` in {locale:?}"
            );
        }
    }

    assert_eq!(
        catalog
            .try_text(Locale::En, "shell.connection_center.probe_scope")
            .as_deref(),
        Some("Probe")
    );
    assert_eq!(
        catalog
            .try_text(Locale::ZhCn, "shell.connection_center.probe_scope")
            .as_deref(),
        Some("探测")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::En,
                "shell.connection_center.endpoint_label",
                &[("scope", &"public")],
            )
            .as_deref(),
        Some("API Endpoint: public")
    );
    assert_eq!(
        catalog
            .try_format(
                Locale::ZhCn,
                "shell.connection_center.endpoint_label",
                &[("scope", &"public")],
            )
            .as_deref(),
        Some("API 端点: public")
    );
    for (key, param, val) in [
        ("shell.connection_center.endpoint_label", "scope", "spot"),
        ("shell.connection_center.route_label", "route", "Direct"),
        ("shell.connection_center.rtt_ms", "ms", "18"),
        ("shell.selector.connect_venue", "venue", "Binance"),
        ("shell.selector.connecting_venue", "venue", "Binance"),
        ("shell.selector.disconnected_hint", "venue", "Binance"),
        ("shell.selector.credentials_hint", "venue", "Longbridge"),
        ("shell.selector.current_route", "route", "Direct"),
        ("widget.common.venue_disconnected_title", "venue", "Binance"),
        ("widget.common.venue_disconnected_desc", "venue", "Binance"),
        ("widget.common.connect_venue", "venue", "Binance"),
    ] {
        for locale in Locale::ALL {
            let formatted = catalog
                .try_format(locale, key, &[(param, &val)])
                .unwrap_or_else(|| panic!("missing formatted key `{key}` in {locale:?}"));
            assert!(formatted.contains(val));
        }
    }
}

#[test]
fn embedded_catalog_matches_runtime_yaml_catalog_exactly() {
    let embedded_catalog = embedded();
    let runtime_catalog = I18n::from_yaml(
        include_str!("../locales/en.yaml"),
        include_str!("../locales/zh-CN.yaml"),
    )
    .expect("embedded yaml sources parse cleanly");

    for locale in Locale::ALL {
        let embedded_keys = embedded_catalog.keys(locale);
        let runtime_keys = runtime_catalog.keys(locale);
        assert_eq!(embedded_keys, runtime_keys);

        for key in &embedded_keys {
            let key_str = key.as_str();
            let emb_params = embedded_catalog.placeholders(locale, key_str);
            let run_params = runtime_catalog.placeholders(locale, key_str);
            assert_eq!(
                emb_params, run_params,
                "placeholder parity mismatch with runtime yaml for `{key_str}`"
            );
            assert_eq!(
                embedded_catalog.try_text(locale, key_str),
                runtime_catalog.try_text(locale, key_str),
                "static text mismatch with runtime yaml for `{key_str}`"
            );

            if let Some(params) = emb_params
                && !params.is_empty()
            {
                let vals: Vec<String> = params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| format!("{p}_{i}"))
                    .collect();
                let args: Vec<(&str, &dyn Display)> = params
                    .iter()
                    .zip(vals.iter())
                    .map(|(p, v)| (p.as_str(), v as &dyn Display))
                    .collect();
                assert_eq!(
                    embedded_catalog.try_format(locale, key_str, &args),
                    runtime_catalog.try_format(locale, key_str, &args),
                    "formatted text mismatch with runtime yaml for `{key_str}`"
                );
            }
        }
    }
}

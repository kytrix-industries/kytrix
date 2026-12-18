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
        "widget.market_trades.select_instrument_prompt",
        "widget.order_book.select_instrument_prompt",
        "widget.perpetual_metrics.select_instrument_prompt",
    ] {
        let en = catalog.try_text(Locale::En, key).expect("en prompt");
        let zh = catalog.try_text(Locale::ZhCn, key).expect("zh prompt");
        assert!(
            !en.to_lowercase().contains("top left"),
            "stale en {key}: {en}"
        );
        assert!(!zh.contains("左上角"), "stale zh {key}: {zh}");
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

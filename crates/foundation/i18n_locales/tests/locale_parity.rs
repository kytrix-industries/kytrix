use std::{sync::Arc, time::Instant};

use i18n::Locale;
use i18n_locales::embedded;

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

    for key in &en_keys {
        if key.as_str() == "widget.prediction_market.date.clock" {
            continue;
        }
        let en_params = catalog.placeholders(Locale::En, key.as_str());
        let zh_params = catalog.placeholders(Locale::ZhCn, key.as_str());
        assert_eq!(en_params, zh_params, "placeholder mismatch for key `{key}`");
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
        "widget.market_trade.select_instrument_prompt",
        "widget.order_book.select_instrument_prompt",
        "widget.perpetual_statistics.select_instrument_prompt",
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

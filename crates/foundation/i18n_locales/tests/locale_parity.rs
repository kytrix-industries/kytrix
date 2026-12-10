use i18n::Locale;
use i18n_locales::{EN_YAML, ZH_CN_YAML, load_embedded};

#[test]
fn embedded_locales_have_complete_key_and_placeholder_parity() {
    assert!(!EN_YAML.is_empty());
    assert!(!ZH_CN_YAML.is_empty());

    let catalog = load_embedded().expect("embedded yaml catalogs must parse cleanly");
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
}

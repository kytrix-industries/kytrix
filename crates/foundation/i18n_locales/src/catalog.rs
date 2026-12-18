use std::sync::{Arc, LazyLock};

use i18n::catalog::I18n;

include!(concat!(env!("OUT_DIR"), "/embedded_locales.rs"));

static EMBEDDED: LazyLock<Arc<I18n>> =
    LazyLock::new(|| Arc::new(I18n::from_static(EN_ENTRIES, ZH_CN_ENTRIES)));

pub fn embedded() -> Arc<I18n> {
    Arc::clone(&EMBEDDED)
}

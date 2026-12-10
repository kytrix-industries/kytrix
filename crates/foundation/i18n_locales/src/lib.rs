use i18n::{I18n, I18nError};

pub const EN_YAML: &str = include_str!("../locales/en.yaml");
pub const ZH_CN_YAML: &str = include_str!("../locales/zh-CN.yaml");

pub fn load_embedded() -> Result<I18n, I18nError> {
    I18n::from_yaml(EN_YAML, ZH_CN_YAML)
}

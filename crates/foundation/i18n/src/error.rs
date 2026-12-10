use smol_str::SmolStr;
use thiserror::Error;

use crate::locale::Locale;

#[derive(Debug, Error)]
pub enum I18nError {
    #[error("invalid yaml for locale {locale:?}: {message}")]
    InvalidYaml { locale: Locale, message: SmolStr },
    #[error("root yaml node for locale {locale:?} must be a mapping")]
    RootNotMapping { locale: Locale },
    #[error("empty translation key in locale {locale:?}")]
    EmptyKey { locale: Locale },
    #[error("duplicate translation key `{key}` in locale {locale:?}")]
    DuplicateKey { locale: Locale, key: SmolStr },
    #[error("unclosed placeholder in template for key `{key}`")]
    UnclosedPlaceholder { key: SmolStr },
    #[error("empty placeholder name in template for key `{key}`")]
    EmptyPlaceholder { key: SmolStr },
    #[error("invalid placeholder name `{name}` in template for key `{key}`")]
    InvalidPlaceholder { key: SmolStr, name: SmolStr },
}

mod catalog;
mod error;
mod locale;
mod template;
mod translate;

#[cfg(test)]
mod i18n_tests;

pub use catalog::{I18n, StaticEntry};
pub use error::I18nError;
pub use locale::Locale;
pub use template::{StaticTemplate, StaticTemplatePart};
pub use translate::Translate;

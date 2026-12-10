use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use smol_str::SmolStr;

use crate::{catalog::I18n, locale::Locale};

#[derive(Clone, Debug)]
pub struct Translate {
    catalog: Arc<I18n>,
    active: Arc<AtomicU8>,
}

impl Translate {
    pub fn new(catalog: Arc<I18n>, initial: Locale) -> Self {
        Self {
            catalog,
            active: Arc::new(AtomicU8::new(initial as u8)),
        }
    }

    pub fn locale(&self) -> Locale {
        Locale::from_u8(self.active.load(Ordering::Acquire))
    }

    pub fn set_locale(&self, locale: Locale) -> bool {
        let prev = self.active.swap(locale as u8, Ordering::AcqRel);
        prev != locale as u8
    }

    pub fn catalog(&self) -> &Arc<I18n> {
        &self.catalog
    }

    pub fn try_text(&self, key: &str) -> Option<SmolStr> {
        self.catalog.try_text(self.locale(), key)
    }

    pub fn text(&self, key: &str) -> SmolStr {
        self.catalog.text(self.locale(), key)
    }

    pub fn try_format(&self, key: &str, args: &[(&str, &dyn fmt::Display)]) -> Option<SmolStr> {
        self.catalog.try_format(self.locale(), key, args)
    }

    pub fn format(&self, key: &str, args: &[(&str, &dyn fmt::Display)]) -> SmolStr {
        self.catalog.format(self.locale(), key, args)
    }
}

#[macro_export]
macro_rules! t {
    ($translate:expr, $key:expr $(,)?) => {
        $translate.text($key)
    };
    ($translate:expr, $key:expr, $($name:ident $(= $value:expr)?),+ $(,)?) => {{
        let args: &[(&str, &dyn ::std::fmt::Display)] = &[
            $(
                (stringify!($name), $crate::__t_arg!($name $(= $value)?)),
            )+
        ];
        $translate.format($key, args)
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! __t_arg {
    ($name:ident = $value:expr) => {
        &$value
    };
    ($name:ident) => {
        &$name
    };
}

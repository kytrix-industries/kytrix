use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum GenericFontRole {
    SansSerif,
    SystemUi,
    Monospace,
    Emoji,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CoreFontSpec {
    pub families: &'static [&'static str],
    pub generic_bindings: &'static [(GenericFontRole, &'static [&'static str])],
}

pub trait SystemFontLocator: Send + Sync {
    fn core_spec(&self) -> CoreFontSpec;
    fn resolve_font_paths(&self, families: &[&str]) -> Vec<PathBuf>;
}

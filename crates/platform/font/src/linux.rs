use std::path::PathBuf;

use crate::api::{CoreFontSpec, SystemFontLocator};

#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxFontLocator;

impl SystemFontLocator for LinuxFontLocator {
    fn core_spec(&self) -> CoreFontSpec {
        CoreFontSpec {
            families: &[],
            generic_bindings: &[],
        }
    }

    fn resolve_font_paths(&self, _families: &[&str]) -> Vec<PathBuf> {
        Vec::new()
    }
}

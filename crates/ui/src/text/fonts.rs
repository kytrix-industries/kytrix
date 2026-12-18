use std::{path::PathBuf, sync::OnceLock};

use parley::{
    FontContext,
    fontique::{Collection, CollectionOptions, GenericFamily, SourceCache},
};
use platform_font::{
    api::{GenericFontRole, SystemFontLocator},
    native::NativeFontLocator,
};

static TARGETED_FONT_CTX: OnceLock<Option<FontContext>> = OnceLock::new();

fn map_generic_role(role: GenericFontRole) -> GenericFamily {
    match role {
        GenericFontRole::SansSerif => GenericFamily::SansSerif,
        GenericFontRole::SystemUi => GenericFamily::SystemUi,
        GenericFontRole::Monospace => GenericFamily::Monospace,
        GenericFontRole::Emoji => GenericFamily::Emoji,
    }
}

pub(crate) fn build_targeted_font_context_from_paths(
    paths: &[PathBuf],
    bindings: &[(GenericFontRole, &[&str])],
) -> Option<FontContext> {
    if paths.is_empty() {
        return None;
    }
    let mut collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    collection.load_fonts_from_paths(paths);
    collection.family_ids().next()?;
    for &(role, names) in bindings {
        let ids: Vec<_> = names
            .iter()
            .filter_map(|name| collection.family_id(name))
            .collect();
        if !ids.is_empty() {
            collection.set_generic_families(map_generic_role(role), ids.into_iter());
        }
    }
    Some(FontContext {
        collection,
        source_cache: SourceCache::default(),
    })
}

pub(crate) fn targeted_font_context_with(
    cached: Option<&FontContext>,
    fallback: &mut dyn FnMut() -> FontContext,
) -> (FontContext, bool) {
    if let Some(ctx) = cached {
        (ctx.clone(), false)
    } else {
        (fallback(), true)
    }
}

pub(crate) fn build_context_with_locator(locator: &dyn SystemFontLocator) -> Option<FontContext> {
    let spec = locator.core_spec();
    let paths = locator.resolve_font_paths(spec.families);
    build_targeted_font_context_from_paths(&paths, spec.generic_bindings)
}

pub(crate) fn targeted_font_context() -> (FontContext, bool) {
    let cached =
        TARGETED_FONT_CTX.get_or_init(|| build_context_with_locator(&NativeFontLocator {}));
    targeted_font_context_with(cached.as_ref(), &mut FontContext::new)
}

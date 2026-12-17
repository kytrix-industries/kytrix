use std::{path::PathBuf, sync::OnceLock};

use objc2_core_foundation::{
    CFArray, CFDictionary, CFRetained, CFString, CFType, CFURL, CFURLPathStyle,
};
use objc2_core_text::{CTFont, CTFontDescriptor, kCTFontFamilyNameAttribute, kCTFontURLAttribute};
use parley::{
    FontContext,
    fontique::{Collection, CollectionOptions, GenericFamily, SourceCache},
};

const CORE_MACOS_FAMILIES: [&str; 11] = [
    ".AppleSystemUIFont",
    "SF Pro Text",
    "Helvetica Neue",
    "Arial",
    "PingFang SC",
    "Hiragino Sans GB",
    "SF Mono",
    "Menlo",
    "Monaco",
    "Apple Color Emoji",
    "Apple Symbols",
];

const CORE_GENERIC_BINDINGS: [(GenericFamily, &[&str]); 4] = [
    (
        GenericFamily::SansSerif,
        &[
            ".SF NS",
            "SF Pro Text",
            "Helvetica Neue",
            "Arial",
            "PingFang SC",
            "Hiragino Sans GB",
        ],
    ),
    (
        GenericFamily::SystemUi,
        &[".SF NS", "SF Pro Text", "Helvetica Neue", "PingFang SC"],
    ),
    (
        GenericFamily::Monospace,
        &[".SF NS Mono", "SF Mono", "Menlo", "Monaco", "PingFang SC"],
    ),
    (GenericFamily::Emoji, &["Apple Color Emoji"]),
];

static TARGETED_FONT_CTX: OnceLock<Option<FontContext>> = OnceLock::new();

pub(crate) fn path_from_cfurl(url: &CFURL) -> Option<PathBuf> {
    url.file_system_path(CFURLPathStyle::CFURLPOSIXPathStyle)
        .map(|s| PathBuf::from(s.to_string()))
}

pub(crate) fn path_from_cf_value(value: CFRetained<CFType>) -> Option<PathBuf> {
    value
        .downcast::<CFURL>()
        .ok()
        .and_then(|url| path_from_cfurl(&url))
}

fn descriptor_font_path(descriptor: &CTFontDescriptor) -> Option<PathBuf> {
    let attr = unsafe { descriptor.attribute(kCTFontURLAttribute) }.or_else(|| {
        let font = unsafe { CTFont::with_font_descriptor(descriptor, 0.0, std::ptr::null()) };
        unsafe { font.attribute(kCTFontURLAttribute) }
    });
    attr.and_then(path_from_cf_value)
}

pub(crate) fn match_family_descriptors(
    family_name: &str,
) -> Option<CFRetained<CFArray<CTFontDescriptor>>> {
    let family_cf = CFString::from_str(family_name);
    let attrs = CFDictionary::from_slices(&[unsafe { kCTFontFamilyNameAttribute }], &[&*family_cf]);
    let descriptor = unsafe { CTFontDescriptor::with_attributes(attrs.as_opaque()) };
    let matched = unsafe { descriptor.matching_font_descriptors(None) }?;
    Some(unsafe { CFRetained::cast_unchecked(matched) })
}

pub(crate) fn collect_family_paths_with(
    count: usize,
    get_path: &mut dyn FnMut(usize) -> Option<PathBuf>,
    paths: &mut Vec<PathBuf>,
) {
    for idx in 0..count {
        if let Some(path) = get_path(idx)
            && !paths.iter().any(|existing| existing == &path)
        {
            paths.push(path);
        }
    }
}

pub(crate) fn resolve_core_font_paths_with(
    families: &[&str],
    match_descriptors: &mut dyn FnMut(&str) -> Option<CFRetained<CFArray<CTFontDescriptor>>>,
) -> Vec<PathBuf> {
    let mut paths = Vec::with_capacity(24);
    for &family_name in families {
        if let Some(descriptors) = match_descriptors(family_name) {
            collect_family_paths_with(
                descriptors.len(),
                &mut |idx| {
                    descriptors
                        .get(idx)
                        .and_then(|desc| descriptor_font_path(&desc))
                },
                &mut paths,
            );
        }
    }
    paths
}

pub(crate) fn resolve_core_font_paths_for(families: &[&str]) -> Vec<PathBuf> {
    resolve_core_font_paths_with(families, &mut match_family_descriptors)
}

pub(crate) fn build_targeted_font_context_from_paths(paths: &[PathBuf]) -> Option<FontContext> {
    if paths.is_empty() {
        return None;
    }
    let mut collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    collection.load_fonts_from_paths(paths);
    collection.family_ids().next()?;
    for &(generic, names) in &CORE_GENERIC_BINDINGS {
        let ids: Vec<_> = names
            .iter()
            .filter_map(|name| collection.family_id(name))
            .collect();
        if !ids.is_empty() {
            collection.set_generic_families(generic, ids.into_iter());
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

pub(crate) fn targeted_font_context() -> (FontContext, bool) {
    let cached = TARGETED_FONT_CTX.get_or_init(|| {
        let paths = resolve_core_font_paths_for(&CORE_MACOS_FAMILIES);
        build_targeted_font_context_from_paths(&paths)
    });
    targeted_font_context_with(cached.as_ref(), &mut FontContext::new)
}

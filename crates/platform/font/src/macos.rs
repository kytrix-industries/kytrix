use std::path::PathBuf;

use objc2_core_foundation::{
    CFArray, CFDictionary, CFRetained, CFString, CFType, CFURL, CFURLPathStyle,
};
use objc2_core_text::{CTFont, CTFontDescriptor, kCTFontFamilyNameAttribute, kCTFontURLAttribute};

use crate::api::{CoreFontSpec, GenericFontRole, SystemFontLocator};

pub const CORE_MACOS_FAMILIES: [&str; 11] = [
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

pub const CORE_GENERIC_BINDINGS: [(GenericFontRole, &[&str]); 4] = [
    (
        GenericFontRole::SansSerif,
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
        GenericFontRole::SystemUi,
        &[".SF NS", "SF Pro Text", "Helvetica Neue", "PingFang SC"],
    ),
    (
        GenericFontRole::Monospace,
        &[".SF NS Mono", "SF Mono", "Menlo", "Monaco", "PingFang SC"],
    ),
    (GenericFontRole::Emoji, &["Apple Color Emoji"]),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct MacOsFontLocator;

impl SystemFontLocator for MacOsFontLocator {
    fn core_spec(&self) -> CoreFontSpec {
        CoreFontSpec {
            families: &CORE_MACOS_FAMILIES,
            generic_bindings: &CORE_GENERIC_BINDINGS,
        }
    }

    fn resolve_font_paths(&self, families: &[&str]) -> Vec<PathBuf> {
        resolve_core_font_paths_for(families)
    }
}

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

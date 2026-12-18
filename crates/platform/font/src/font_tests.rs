use std::collections::HashSet;

use crate::{
    api::{GenericFontRole, SystemFontLocator},
    native::NativeFontLocator,
};

#[test]
fn generic_font_role_and_native_locator_contract() {
    let roles = [
        GenericFontRole::SansSerif,
        GenericFontRole::SystemUi,
        GenericFontRole::Monospace,
        GenericFontRole::Emoji,
    ];
    let set: HashSet<GenericFontRole> = roles.into_iter().collect();
    assert_eq!(set.len(), 4);

    let locator = NativeFontLocator::default();
    let trait_obj: &dyn SystemFontLocator = &locator;
    let spec = trait_obj.core_spec();
    let copy_spec = spec;
    assert_eq!(spec, copy_spec);
    let _ = format!("{spec:?}");
}

#[cfg(target_os = "windows")]
#[test]
fn windows_font_locator_helpers_and_core_families() {
    use std::path::PathBuf;

    use crate::windows::{
        CORE_GENERIC_BINDINGS, CORE_WINDOWS_FAMILIES, WindowsFontLocator,
        collect_family_paths_with, path_from_wide_buf, resolve_core_font_paths_with,
    };

    assert_eq!(path_from_wide_buf(vec![b'a' as u16, 0]), PathBuf::from("a"));
    assert_eq!(path_from_wide_buf(vec![b'b' as u16]), PathBuf::from("b"));

    let mut fake_paths = Vec::new();
    collect_family_paths_with(
        3,
        &mut |i| match i {
            0 => None,
            _ => Some(PathBuf::from("C:\\Windows\\Fonts\\seg.ttf")),
        },
        &mut fake_paths,
    );
    assert_eq!(fake_paths.len(), 1);

    assert!(resolve_core_font_paths_with(&["Segoe UI"], &mut || None).is_empty());

    let locator = WindowsFontLocator;
    let spec = locator.core_spec();
    assert_eq!(spec.families, &CORE_WINDOWS_FAMILIES);
    assert_eq!(spec.generic_bindings, &CORE_GENERIC_BINDINGS);
    assert_eq!(spec.generic_bindings.len(), 4);

    let core_paths = locator.resolve_font_paths(&["Segoe UI", "NonExistentKytrixFamily12345"]);
    assert!(!core_paths.is_empty());
    assert!(core_paths.iter().all(|p| p.exists()));

    let all_core = locator.resolve_font_paths(spec.families);
    assert!(!all_core.is_empty());

    assert!(
        locator
            .resolve_font_paths(&["__KytrixMissingFontFamily__"])
            .is_empty()
    );
    assert!(locator.resolve_font_paths(&[]).is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_font_locator_helpers_and_core_families() {
    use std::path::PathBuf;

    use objc2_core_foundation::{CFNumber, CFRetained, CFType};

    use crate::macos::{
        CORE_GENERIC_BINDINGS, CORE_MACOS_FAMILIES, MacOsFontLocator, collect_family_paths_with,
        match_family_descriptors, path_from_cf_value, resolve_core_font_paths_with,
    };

    let cf_num = CFNumber::new_i32(7);
    let cf_type: CFRetained<CFType> = unsafe { CFRetained::cast_unchecked(cf_num) };
    assert!(path_from_cf_value(cf_type).is_none());

    let mut paths = Vec::new();
    collect_family_paths_with(
        3,
        &mut |i| match i {
            0 => Some(PathBuf::from(
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            )),
            1 => Some(PathBuf::from(
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            )),
            _ => None,
        },
        &mut paths,
    );
    assert_eq!(paths.len(), 1);

    let _ = match_family_descriptors("__KytrixMissingFontFamily__");
    let empty_paths = resolve_core_font_paths_with(&["A", "B"], &mut |_| None);
    assert!(empty_paths.is_empty());

    let locator = MacOsFontLocator;
    let spec = locator.core_spec();
    assert_eq!(spec.families, &CORE_MACOS_FAMILIES);
    assert_eq!(spec.generic_bindings, &CORE_GENERIC_BINDINGS);
    assert_eq!(spec.generic_bindings.len(), 4);

    let resolved = locator.resolve_font_paths(&["Helvetica Neue", "Menlo"]);
    assert!(!resolved.is_empty());
    assert!(resolved.iter().all(|p| p.exists()));

    let all_core = locator.resolve_font_paths(spec.families);
    assert!(!all_core.is_empty());

    assert!(
        locator
            .resolve_font_paths(&["__KytrixMissingFontFamily__"])
            .is_empty()
    );
    assert!(locator.resolve_font_paths(&[]).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn linux_font_locator_returns_empty_spec_and_paths() {
    use crate::linux::LinuxFontLocator;

    let locator = LinuxFontLocator;
    let spec = locator.core_spec();
    assert!(spec.families.is_empty());
    assert!(spec.generic_bindings.is_empty());
    assert!(
        locator
            .resolve_font_paths(&["Sans", "Monospace"])
            .is_empty()
    );
}

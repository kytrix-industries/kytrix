use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
};

use windows::{
    Win32::Graphics::DirectWrite::{
        DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection,
        IDWriteFontFace, IDWriteFontFamily, IDWriteFontFile, IDWriteLocalFontFileLoader,
    },
    core::{BOOL, Interface, PCWSTR},
};

use crate::api::{CoreFontSpec, GenericFontRole, SystemFontLocator};

pub const CORE_WINDOWS_FAMILIES: [&str; 6] = [
    "Segoe UI",
    "Microsoft YaHei UI",
    "Cascadia Mono",
    "Consolas",
    "Segoe UI Emoji",
    "Segoe UI Symbol",
];

pub const CORE_GENERIC_BINDINGS: [(GenericFontRole, &[&str]); 4] = [
    (
        GenericFontRole::SansSerif,
        &["Segoe UI", "Microsoft YaHei UI"],
    ),
    (
        GenericFontRole::SystemUi,
        &["Segoe UI", "Microsoft YaHei UI"],
    ),
    (
        GenericFontRole::Monospace,
        &["Cascadia Mono", "Consolas", "Microsoft YaHei UI"],
    ),
    (GenericFontRole::Emoji, &["Segoe UI Emoji"]),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsFontLocator;

impl SystemFontLocator for WindowsFontLocator {
    fn core_spec(&self) -> CoreFontSpec {
        CoreFontSpec {
            families: &CORE_WINDOWS_FAMILIES,
            generic_bindings: &CORE_GENERIC_BINDINGS,
        }
    }

    fn resolve_font_paths(&self, families: &[&str]) -> Vec<PathBuf> {
        resolve_core_font_paths_for(families)
    }
}

pub(crate) fn path_from_wide_buf(mut buf: Vec<u16>) -> PathBuf {
    if buf.last() == Some(&0) {
        buf.pop();
    }
    PathBuf::from(OsString::from_wide(&buf))
}

fn font_face_local_path(face: &IDWriteFontFace) -> Option<PathBuf> {
    let mut file: Option<IDWriteFontFile> = None;
    unsafe {
        face.GetFiles(&mut 1, Some(&mut file))
            .ok()
            .and(file)
            .and_then(|file| {
                let mut ref_key: *mut c_void = std::ptr::null_mut();
                let mut ref_key_size = 0u32;
                file.GetReferenceKey(&mut ref_key, &mut ref_key_size)
                    .and_then(|()| file.GetLoader())
                    .and_then(|loader| loader.cast::<IDWriteLocalFontFileLoader>())
                    .and_then(|local_loader| {
                        local_loader
                            .GetFilePathLengthFromKey(ref_key, ref_key_size)
                            .and_then(|len| {
                                let mut buf = vec![0u16; len as usize + 1];
                                local_loader
                                    .GetFilePathFromKey(ref_key, ref_key_size, &mut buf)
                                    .map(|()| path_from_wide_buf(buf))
                            })
                    })
                    .ok()
            })
    }
}

pub(crate) fn collect_family_paths_with(
    count: u32,
    get_path: &mut dyn FnMut(u32) -> Option<PathBuf>,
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

fn collect_family_paths(family: &IDWriteFontFamily, paths: &mut Vec<PathBuf>) {
    let count = unsafe { family.GetFontCount() };
    collect_family_paths_with(
        count,
        &mut |idx| {
            unsafe { family.GetFont(idx) }
                .ok()
                .filter(|font| unsafe { font.GetSimulations() }.0 == 0)
                .and_then(|font| unsafe { font.CreateFontFace() }.ok())
                .and_then(|face| font_face_local_path(&face))
        },
        paths,
    );
}

pub(crate) fn resolve_core_font_paths_with(
    families: &[&str],
    get_collection: &mut dyn FnMut() -> Option<IDWriteFontCollection>,
) -> Vec<PathBuf> {
    let Some(col) = get_collection() else {
        return Vec::new();
    };
    let mut paths = Vec::with_capacity(24);
    let mut name_buf: Vec<u16> = Vec::with_capacity(64);
    for &family_name in families {
        name_buf.clear();
        name_buf.extend(family_name.encode_utf16());
        name_buf.push(0);
        let mut index = 0u32;
        let mut exists = BOOL(0);
        if unsafe { col.FindFamilyName(PCWSTR(name_buf.as_ptr()), &mut index, &mut exists) }.is_ok()
            && exists.as_bool()
            && let Ok(family) = (unsafe { col.GetFontFamily(index) })
        {
            collect_family_paths(&family, &mut paths);
        }
    }
    paths
}

pub(crate) fn resolve_core_font_paths_for(families: &[&str]) -> Vec<PathBuf> {
    resolve_core_font_paths_with(families, &mut || {
        unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) }
            .ok()
            .and_then(|factory| {
                let mut col: Option<IDWriteFontCollection> = None;
                unsafe { factory.GetSystemFontCollection(&mut col, false) }
                    .ok()
                    .and(col)
            })
    })
}

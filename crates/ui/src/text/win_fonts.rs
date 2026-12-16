use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    sync::OnceLock,
};

use parley::{
    FontContext,
    fontique::{Collection, CollectionOptions, GenericFamily, SourceCache},
};
use windows::{
    Win32::Graphics::DirectWrite::{
        DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteFontCollection,
        IDWriteFontFace, IDWriteFontFamily, IDWriteFontFile, IDWriteLocalFontFileLoader,
    },
    core::{BOOL, Interface, PCWSTR},
};

const CORE_WINDOWS_FAMILIES: [&str; 6] = [
    "Segoe UI",
    "Microsoft YaHei UI",
    "Cascadia Mono",
    "Consolas",
    "Segoe UI Emoji",
    "Segoe UI Symbol",
];

const CORE_GENERIC_BINDINGS: [(GenericFamily, &[&str]); 4] = [
    (
        GenericFamily::SansSerif,
        &["Segoe UI", "Microsoft YaHei UI"],
    ),
    (GenericFamily::SystemUi, &["Segoe UI", "Microsoft YaHei UI"]),
    (
        GenericFamily::Monospace,
        &["Cascadia Mono", "Consolas", "Microsoft YaHei UI"],
    ),
    (GenericFamily::Emoji, &["Segoe UI Emoji"]),
];

static TARGETED_FONT_CTX: OnceLock<Option<FontContext>> = OnceLock::new();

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
        let paths = resolve_core_font_paths_for(&CORE_WINDOWS_FAMILIES);
        build_targeted_font_context_from_paths(&paths)
    });
    targeted_font_context_with(cached.as_ref(), &mut FontContext::new)
}

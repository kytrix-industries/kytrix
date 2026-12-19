use std::{
    collections::VecDeque,
    ffi::{OsString, c_void},
    hash::{Hash, Hasher},
    mem::ManuallyDrop,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

use ahash::{AHashMap, AHasher};
use windows::{
    Win32::{
        Foundation::{E_NOINTERFACE, E_POINTER, S_OK},
        Graphics::DirectWrite::{
            DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_AXIS_TAG, DWRITE_FONT_AXIS_VALUE,
            DWRITE_FONT_SIMULATIONS_BOLD, DWRITE_FONT_SIMULATIONS_NONE, DWRITE_GLYPH_OFFSET,
            DWRITE_GLYPH_RUN, DWRITE_GRID_FIT_MODE_DEFAULT, DWRITE_GRID_FIT_MODE_ENABLED,
            DWRITE_MATRIX, DWRITE_MEASURING_MODE_NATURAL, DWRITE_RENDERING_MODE1_NATURAL,
            DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC, DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
            DWRITE_TEXTURE_ALIASED_1x1, DWriteCreateFactory, IDWriteFactory, IDWriteFactory3,
            IDWriteFactory5, IDWriteFactory6, IDWriteFontCollection, IDWriteFontFace,
            IDWriteFontFace5, IDWriteFontFamily, IDWriteFontFile, IDWriteInMemoryFontFileLoader,
            IDWriteLocalFontFileLoader,
        },
    },
    core::{BOOL, GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR},
};

use crate::api::{
    CoreFontSpec, GenericFontRole, GlyphRasterRequest, GlyphRasterizer, RasterizedGlyphMetrics,
    SystemFontLocator,
};

const MAX_CACHED_FONT_FILES: usize = 64;
const MAX_CACHED_FACES: usize = 128;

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

struct SharedDWrite {
    factory6: IDWriteFactory6,
    factory3: IDWriteFactory3,
    factory: IDWriteFactory,
    in_memory_loader: IDWriteInMemoryFontFileLoader,
}

unsafe impl Send for SharedDWrite {}
unsafe impl Sync for SharedDWrite {}

static SHARED_DWRITE: OnceLock<Option<SharedDWrite>> = OnceLock::new();

fn shared_dwrite() -> Option<&'static SharedDWrite> {
    SHARED_DWRITE
        .get_or_init(|| unsafe {
            let factory6: IDWriteFactory6 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            let factory3: IDWriteFactory3 = factory6.cast().ok()?;
            let factory5: IDWriteFactory5 = factory6.cast().ok()?;
            let factory: IDWriteFactory = factory6.cast().ok()?;
            let in_memory_loader = factory5.CreateInMemoryFontFileLoader().ok()?;
            factory.RegisterFontFileLoader(&in_memory_loader).ok()?;
            Some(SharedDWrite {
                factory6,
                factory3,
                factory,
                in_memory_loader,
            })
        })
        .as_ref()
}

#[repr(C)]
pub(crate) struct BlobComOwner {
    vtable: &'static IUnknown_Vtbl,
    ref_count: AtomicU32,
    blob: Arc<dyn AsRef<[u8]> + Send + Sync>,
}

static BLOB_COM_OWNER_VTABLE: IUnknown_Vtbl = IUnknown_Vtbl {
    QueryInterface: blob_owner_query_interface,
    AddRef: blob_owner_add_ref,
    Release: blob_owner_release,
};

impl BlobComOwner {
    pub(crate) fn into_unknown(blob: Arc<dyn AsRef<[u8]> + Send + Sync>) -> IUnknown {
        let ptr = Box::into_raw(Box::new(Self {
            vtable: &BLOB_COM_OWNER_VTABLE,
            ref_count: AtomicU32::new(1),
            blob,
        }));
        unsafe { IUnknown::from_raw(ptr.cast()) }
    }
}

unsafe extern "system" fn blob_owner_query_interface(
    this: *mut c_void,
    iid: *const GUID,
    interface: *mut *mut c_void,
) -> HRESULT {
    if interface.is_null() {
        return E_POINTER;
    }
    if iid.is_null() {
        unsafe { *interface = std::ptr::null_mut() };
        return E_NOINTERFACE;
    }
    if unsafe { *iid } == IUnknown::IID {
        let owner = unsafe { &*(this as *const BlobComOwner) };
        owner.ref_count.fetch_add(1, Ordering::Relaxed);
        unsafe { *interface = this };
        S_OK
    } else {
        unsafe { *interface = std::ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn blob_owner_add_ref(this: *mut c_void) -> u32 {
    let owner = unsafe { &*(this as *const BlobComOwner) };
    owner.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn blob_owner_release(this: *mut c_void) -> u32 {
    let owner = unsafe { &*(this as *const BlobComOwner) };
    let prev = owner.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(unsafe { Box::from_raw(this as *mut BlobComOwner) });
    }
    prev.saturating_sub(1)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct FaceCacheKey {
    font_id: u64,
    face_index: u32,
    embolden: bool,
    axis_hash: u64,
}

#[derive(Default)]
pub struct WindowsGlyphRasterizer {
    font_files: AHashMap<u64, IDWriteFontFile>,
    font_file_order: VecDeque<u64>,
    faces: AHashMap<FaceCacheKey, IDWriteFontFace5>,
    face_order: VecDeque<FaceCacheKey>,
    axis_scratch: Vec<DWRITE_FONT_AXIS_VALUE>,
}

fn hash_axis_values(axis_values: &[(u32, f32)]) -> u64 {
    let mut hasher = AHasher::default();
    axis_values.len().hash(&mut hasher);
    for &(tag, value) in axis_values {
        tag.hash(&mut hasher);
        value.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

impl WindowsGlyphRasterizer {
    fn get_or_create_font_file(
        &mut self,
        shared: &SharedDWrite,
        req: &GlyphRasterRequest<'_>,
    ) -> Option<IDWriteFontFile> {
        if let Some(existing) = self.font_files.get(&req.font.id) {
            return Some(existing.clone());
        }

        let mut owner_guard: Option<IUnknown> = None;
        let (data_ptr, data_len) = if let Some(retain) = req.font.retain {
            let blob = retain();
            let slice: &[u8] = (*blob).as_ref();
            let ptr = slice.as_ptr();
            let len = u32::try_from(slice.len()).ok()?;
            owner_guard = Some(BlobComOwner::into_unknown(blob));
            (ptr, len)
        } else {
            let len = u32::try_from(req.font.bytes.len()).ok()?;
            (req.font.bytes.as_ptr(), len)
        };
        if data_len == 0 {
            return None;
        }

        let font_file = unsafe {
            shared.in_memory_loader.CreateInMemoryFontFileReference(
                &shared.factory,
                data_ptr.cast(),
                data_len,
                owner_guard.as_ref(),
            )
        }
        .ok()?;
        drop(owner_guard);

        while self.font_files.len() >= MAX_CACHED_FONT_FILES {
            if let Some(evicted) = self.font_file_order.pop_front() {
                self.font_files.remove(&evicted);
            } else {
                self.font_files.clear();
            }
        }
        self.font_files.insert(req.font.id, font_file.clone());
        self.font_file_order.push_back(req.font.id);
        Some(font_file)
    }

    fn get_or_create_face(
        &mut self,
        shared: &SharedDWrite,
        req: &GlyphRasterRequest<'_>,
    ) -> Option<IDWriteFontFace5> {
        let axis_hash = hash_axis_values(req.axis_values);
        let key = FaceCacheKey {
            font_id: req.font.id,
            face_index: req.font.face_index,
            embolden: req.embolden,
            axis_hash,
        };
        if let Some(existing) = self.faces.get(&key) {
            return Some(existing.clone());
        }

        let font_file = self.get_or_create_font_file(shared, req)?;
        let resource = unsafe {
            shared
                .factory6
                .CreateFontResource(&font_file, req.font.face_index)
        }
        .ok()?;

        self.axis_scratch.clear();
        for &(tag_be, value) in req.axis_values {
            self.axis_scratch.push(DWRITE_FONT_AXIS_VALUE {
                axisTag: DWRITE_FONT_AXIS_TAG(tag_be.swap_bytes()),
                value,
            });
        }
        let simulations = if req.embolden {
            DWRITE_FONT_SIMULATIONS_BOLD
        } else {
            DWRITE_FONT_SIMULATIONS_NONE
        };
        let face = unsafe { resource.CreateFontFace(simulations, &self.axis_scratch) }.ok()?;

        while self.faces.len() >= MAX_CACHED_FACES {
            if let Some(evicted) = self.face_order.pop_front() {
                self.faces.remove(&evicted);
            } else {
                self.faces.clear();
            }
        }
        self.faces.insert(key, face.clone());
        self.face_order.push_back(key);
        Some(face)
    }
}

impl GlyphRasterizer for WindowsGlyphRasterizer {
    fn rasterize(
        &mut self,
        req: &GlyphRasterRequest<'_>,
        out_alpha: &mut Vec<u8>,
    ) -> Option<RasterizedGlyphMetrics> {
        if !req.size_px.is_finite() || req.size_px <= 0.0 || req.font.bytes.is_empty() {
            return None;
        }
        let shared = shared_dwrite()?;
        let face5 = self.get_or_create_face(shared, req)?;
        let base_face: IDWriteFontFace = face5.cast().ok()?;

        let glyph_index = req.glyph_id;
        let glyph_advance = 0.0_f32;
        let glyph_offset = DWRITE_GLYPH_OFFSET {
            advanceOffset: 0.0,
            ascenderOffset: 0.0,
        };
        let run = DWRITE_GLYPH_RUN {
            fontFace: ManuallyDrop::new(Some(base_face)),
            fontEmSize: req.size_px,
            glyphCount: 1,
            glyphIndices: &glyph_index,
            glyphAdvances: &glyph_advance,
            glyphOffsets: &glyph_offset,
            isSideways: BOOL(0),
            bidiLevel: 0,
        };

        let skew_matrix =
            (req.skew_deg.is_finite() && req.skew_deg != 0.0).then(|| DWRITE_MATRIX {
                m11: 1.0,
                m12: 0.0,
                m21: -(req.skew_deg.to_radians().tan()),
                m22: 1.0,
                dx: 0.0,
                dy: 0.0,
            });
        let transform = skew_matrix.as_ref().map(std::ptr::from_ref);

        let (rendering_mode, grid_fit_mode, baseline_x) = if req.hint_grid {
            (
                DWRITE_RENDERING_MODE1_NATURAL,
                DWRITE_GRID_FIT_MODE_ENABLED,
                0.0_f32,
            )
        } else {
            (
                DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC,
                DWRITE_GRID_FIT_MODE_DEFAULT,
                f32::from(req.subpx_x.min(3)) * 0.25,
            )
        };

        let analysis_res = unsafe {
            shared.factory3.CreateGlyphRunAnalysis(
                &run,
                transform,
                rendering_mode,
                DWRITE_MEASURING_MODE_NATURAL,
                grid_fit_mode,
                DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                baseline_x,
                0.0,
            )
        };
        let _ = ManuallyDrop::into_inner(run.fontFace);
        let analysis = analysis_res.ok()?;

        let bounds = unsafe { analysis.GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1) }.ok()?;
        if bounds.right <= bounds.left || bounds.bottom <= bounds.top {
            out_alpha.clear();
            return Some(RasterizedGlyphMetrics {
                width: 0,
                height: 0,
                bearing_x: 0,
                bearing_y: 0,
            });
        }

        let width_i32 = bounds.right - bounds.left;
        let height_i32 = bounds.bottom - bounds.top;
        let width = u16::try_from(width_i32).ok()?;
        let height = u16::try_from(height_i32).ok()?;
        let bearing_x = i16::try_from(bounds.left).ok()?;
        let bearing_y = i16::try_from(-bounds.top).ok()?;

        out_alpha.resize(usize::from(width) * usize::from(height), 0);
        unsafe { analysis.CreateAlphaTexture(DWRITE_TEXTURE_ALIASED_1x1, &bounds, out_alpha) }
            .ok()?;

        Some(RasterizedGlyphMetrics {
            width,
            height,
            bearing_x,
            bearing_y,
        })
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

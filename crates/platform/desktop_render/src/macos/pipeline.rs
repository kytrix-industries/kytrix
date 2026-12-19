use std::{
    fs,
    mem::size_of,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::{NSArray, NSProcessInfo, NSString, NSURL};
use objc2_metal::{
    MTLBinaryArchive, MTLBinaryArchiveDescriptor, MTLBlendFactor, MTLBlendOperation,
    MTLColorWriteMask, MTLCompileOptions, MTLDevice, MTLLanguageVersion, MTLLibrary,
    MTLPixelFormat, MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLVertexDescriptor,
    MTLVertexFormat, MTLVertexStepFunction,
};
use sha2::{Digest, Sha256};

use crate::{error::RenderError, packet::GpuChartVertex};

pub(crate) const P_QUAD: usize = 0;
pub(crate) const P_TEX: usize = 1;
pub(crate) const P_CHART: usize = 2;
pub(crate) const P_CHART_GLOW: usize = 3;
pub(crate) const P_LAYER: usize = 4;
pub(crate) const P_KAWASE_DOWN: usize = 5;
pub(crate) const P_BD_COMP: usize = 6;
pub(crate) const P_AMBIENT: usize = 7;
pub(crate) const P_BRAND_LOADER: usize = 8;

pub(crate) const PSO_COUNT: usize = 9;
pub(crate) const TIER_A_PSOS: [usize; 5] = [P_AMBIENT, P_QUAD, P_TEX, P_KAWASE_DOWN, P_BD_COMP];
pub(crate) const TIER_B_PSOS: [usize; 4] = [P_CHART, P_CHART_GLOW, P_LAYER, P_BRAND_LOADER];

const PSO_CACHE_VERSION: u32 = 1;

const COMMON_METAL: &str = include_str!("shaders/common.metal");
const QUAD_METAL: &str = include_str!("shaders/quad.metal");
const TEX_METAL: &str = include_str!("shaders/tex.metal");
const CHART_METAL: &str = include_str!("shaders/chart.metal");
const CHART_GLOW_METAL: &str = include_str!("shaders/chart_glow.metal");
const BACKDROP_METAL: &str = include_str!("shaders/backdrop.metal");
const AMBIENT_METAL: &str = include_str!("shaders/ambient.metal");
const BRAND_LOADER_METAL: &str = include_str!("shaders/brand_loader.metal");

const PSO_SPECS: [(&str, &str, bool, bool, bool); PSO_COUNT] = [
    ("vs_quad", "fs_quad", false, true, true),
    ("vs_tex", "fs_tex", false, true, true),
    ("vs_chart", "fs_chart", true, true, false),
    ("vs_chart_glow", "fs_chart_glow", false, true, false),
    ("vs_fullscreen", "fs_layer", false, true, true),
    ("vs_fullscreen", "fs_kawase_down", false, false, true),
    (
        "vs_backdrop_composite",
        "fs_backdrop_composite",
        false,
        true,
        true,
    ),
    ("vs_ambient", "fs_ambient", false, false, true),
    ("vs_brand_loader", "fs_brand_loader", false, true, false),
];

const PSO_LABELS: [&str; PSO_COUNT] = [
    "kytrix_quad",
    "kytrix_tex",
    "kytrix_chart",
    "kytrix_chart_glow",
    "kytrix_layer",
    "kytrix_kawase_down",
    "kytrix_bd_comp",
    "kytrix_ambient",
    "kytrix_brand_loader",
];

pub(crate) fn pipeline_err(detail: impl std::fmt::Display) -> RenderError {
    RenderError::DeviceInit(detail.to_string().into())
}

pub(crate) struct SendObj<T>(pub T);

unsafe impl<T> Send for SendObj<T> {}
unsafe impl<T> Sync for SendObj<T> {}

pub(crate) struct PsoSlotCell(OnceLock<Retained<ProtocolObject<dyn MTLRenderPipelineState>>>);

impl PsoSlotCell {
    pub(crate) const fn new() -> Self {
        Self(OnceLock::new())
    }

    fn get(&self) -> Option<&ProtocolObject<dyn MTLRenderPipelineState>> {
        self.0.get().map(|v| &**v)
    }

    pub(crate) fn set(&self, pso: Retained<ProtocolObject<dyn MTLRenderPipelineState>>) {
        let _ = self.0.set(pso);
    }
}

pub(crate) struct PsoBank {
    slots: Arc<[PsoSlotCell; PSO_COUNT]>,
    bg_join: Mutex<Option<JoinHandle<Result<(), RenderError>>>>,
    bg_err: Mutex<Option<RenderError>>,
    #[cfg(test)]
    cache_hit: bool,
}

unsafe impl Send for PsoBank {}
unsafe impl Sync for PsoBank {}

impl PsoBank {
    #[cfg(test)]
    pub(crate) fn from_ready(
        psos: [Retained<ProtocolObject<dyn MTLRenderPipelineState>>; PSO_COUNT],
        cache_hit: bool,
    ) -> Self {
        let slots: Arc<[PsoSlotCell; PSO_COUNT]> =
            Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
        for (idx, pso) in psos.into_iter().enumerate() {
            slots[idx].set(pso);
        }
        Self {
            slots,
            bg_join: Mutex::new(None),
            bg_err: Mutex::new(None),
            cache_hit,
        }
    }

    pub(crate) fn from_split(
        slots: Arc<[PsoSlotCell; PSO_COUNT]>,
        bg_handle: JoinHandle<Result<(), RenderError>>,
        cache_hit: bool,
    ) -> Self {
        #[cfg(not(test))]
        let _ = cache_hit;
        Self {
            slots,
            bg_join: Mutex::new(Some(bg_handle)),
            bg_err: Mutex::new(None),
            #[cfg(test)]
            cache_hit,
        }
    }

    #[cfg(test)]
    pub(crate) fn cache_hit(&self) -> bool {
        self.cache_hit
    }

    #[cfg(test)]
    pub(crate) fn is_ready(&self, idx: usize) -> bool {
        self.slots[idx].get().is_some()
    }

    pub(crate) fn wait_all_ready(&self) -> Result<(), RenderError> {
        let mut join_guard = self
            .bg_join
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(h) = join_guard.take() {
            let res = h.join().expect("metal pso worker thread");
            if let Err(err) = res {
                let mut err_slot = self
                    .bg_err
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *err_slot = Some(err);
            }
        }
        drop(join_guard);
        let err_slot = self
            .bg_err
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(err) = err_slot.as_ref() {
            return Err(RenderError::DeviceInit(err.to_string().into()));
        }
        Ok(())
    }

    pub(crate) fn try_get(
        &self,
        idx: usize,
    ) -> Result<&ProtocolObject<dyn MTLRenderPipelineState>, RenderError> {
        if let Some(pso) = self.slots[idx].get() {
            return Ok(pso);
        }
        self.wait_all_ready()?;
        self.slots[idx]
            .get()
            .ok_or_else(|| RenderError::DeviceInit("missing compiled metal pipeline state".into()))
    }
}

impl Drop for PsoBank {
    fn drop(&mut self) {
        let _ = self.wait_all_ready();
    }
}

pub(crate) fn tier_a_source() -> String {
    let mut out = String::with_capacity(
        COMMON_METAL.len()
            + AMBIENT_METAL.len()
            + QUAD_METAL.len()
            + TEX_METAL.len()
            + BACKDROP_METAL.len()
            + 8,
    );
    out.push_str(COMMON_METAL);
    out.push('\n');
    out.push_str(AMBIENT_METAL);
    out.push('\n');
    out.push_str(QUAD_METAL);
    out.push('\n');
    out.push_str(TEX_METAL);
    out.push('\n');
    out.push_str(BACKDROP_METAL);
    out
}

pub(crate) fn tier_b_source() -> String {
    let mut out = String::with_capacity(
        COMMON_METAL.len()
            + CHART_METAL.len()
            + CHART_GLOW_METAL.len()
            + BRAND_LOADER_METAL.len()
            + 8,
    );
    out.push_str(COMMON_METAL);
    out.push('\n');
    out.push_str(CHART_METAL);
    out.push('\n');
    out.push_str(CHART_GLOW_METAL);
    out.push('\n');
    out.push_str(BRAND_LOADER_METAL);
    out
}

pub(crate) fn macos_build_version() -> String {
    NSProcessInfo::processInfo()
        .operatingSystemVersionString()
        .to_string()
}

pub(crate) fn compute_pso_cache_digest(gpu_name: &str, arch: &str, os_build: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(PSO_CACHE_VERSION.to_le_bytes());
    for part in [gpu_name.as_bytes(), arch.as_bytes(), os_build.as_bytes()] {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    for src in [
        COMMON_METAL,
        QUAD_METAL,
        TEX_METAL,
        CHART_METAL,
        CHART_GLOW_METAL,
        BACKDROP_METAL,
        AMBIENT_METAL,
        BRAND_LOADER_METAL,
    ] {
        hasher.update((src.len() as u64).to_le_bytes());
        hasher.update(src.as_bytes());
    }
    hasher.finalize().into()
}

pub(crate) fn hex_digest(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

pub(crate) fn default_pso_cache_path(gpu_name: &str) -> Option<PathBuf> {
    let digest = compute_pso_cache_digest(gpu_name, std::env::consts::ARCH, &macos_build_version());
    pso_cache_path_from_home(std::env::var_os("HOME").map(PathBuf::from), &digest)
}

pub(crate) fn pso_cache_path_from_home(
    home: Option<PathBuf>,
    digest: &[u8; 32],
) -> Option<PathBuf> {
    home.map(|h| {
        h.join("Library")
            .join("Caches")
            .join("Kytrix")
            .join(format!("metal_pso_v1_{}.metallib", hex_digest(digest)))
    })
}

static PSO_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn serialize_binary_archive_atomic_with(
    path: &Path,
    mkdir: &mut dyn FnMut(&Path) -> std::io::Result<()>,
    serialize: &mut dyn FnMut(&Path) -> Result<(), RenderError>,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), RenderError> {
    if let Some(parent) = path.parent() {
        mkdir(parent).map_err(pipeline_err)?;
    }
    let seq = PSO_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    if let Err(err) = serialize(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    rename(&tmp, path).map_err(pipeline_err)
}

pub(crate) fn serialize_binary_archive_atomic(
    archive: &ProtocolObject<dyn MTLBinaryArchive>,
    path: &Path,
) -> Result<(), RenderError> {
    serialize_binary_archive_atomic_with(
        path,
        &mut |p| fs::create_dir_all(p),
        &mut |tmp| {
            let ns_path = NSString::from_str(&tmp.to_string_lossy());
            let url = NSURL::fileURLWithPath(&ns_path);
            archive
                .serializeToURL_error(&url)
                .map_err(|e| pipeline_err(e.localizedDescription()))
        },
        &mut |a, b| fs::rename(a, b),
    )
}

pub(crate) fn compile_library(
    device: &ProtocolObject<dyn MTLDevice>,
    source: &str,
) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, RenderError> {
    let ns_src = NSString::from_str(source);
    let opts = MTLCompileOptions::new();
    opts.setLanguageVersion(MTLLanguageVersion::Version3_1);
    device
        .newLibraryWithSource_options_error(&ns_src, Some(&opts))
        .map_err(|e| pipeline_err(e.localizedDescription()))
}

fn chart_vertex_descriptor() -> Retained<MTLVertexDescriptor> {
    const _: () = assert!(size_of::<GpuChartVertex>() == 32);
    let vd = MTLVertexDescriptor::new();
    let attrs = vd.attributes();
    let specs = [
        (0usize, MTLVertexFormat::Float2, 0usize),
        (1usize, MTLVertexFormat::Float4, 8usize),
        (2usize, MTLVertexFormat::Float, 24usize),
        (3usize, MTLVertexFormat::Float, 28usize),
    ];
    unsafe {
        for (idx, fmt, off) in specs {
            let attr = attrs.objectAtIndexedSubscript(idx);
            attr.setFormat(fmt);
            attr.setOffset(off);
            attr.setBufferIndex(4);
        }
        let layout = vd.layouts().objectAtIndexedSubscript(4);
        layout.setStride(size_of::<GpuChartVertex>());
        layout.setStepFunction(MTLVertexStepFunction::PerVertex);
        layout.setStepRate(1);
    }
    vd
}

pub(crate) fn build_pipeline_descriptor(
    idx: usize,
    lib_a: &ProtocolObject<dyn MTLLibrary>,
    lib_b: Option<&ProtocolObject<dyn MTLLibrary>>,
    archive: Option<&ProtocolObject<dyn MTLBinaryArchive>>,
) -> Result<Retained<MTLRenderPipelineDescriptor>, RenderError> {
    let (vs_name, fs_name, has_vb, premul, in_lib_a) = PSO_SPECS[idx];
    let lib = if in_lib_a {
        lib_a
    } else {
        lib_b.ok_or_else(|| pipeline_err("missing tier B library"))?
    };
    let vs_fn = lib
        .newFunctionWithName(&NSString::from_str(vs_name))
        .ok_or_else(|| pipeline_err(format!("missing vertex function {vs_name}")))?;
    let fs_fn = lib
        .newFunctionWithName(&NSString::from_str(fs_name))
        .ok_or_else(|| pipeline_err(format!("missing fragment function {fs_name}")))?;

    let desc = MTLRenderPipelineDescriptor::new();
    desc.setLabel(Some(&NSString::from_str(PSO_LABELS[idx])));
    desc.setVertexFunction(Some(&vs_fn));
    desc.setFragmentFunction(Some(&fs_fn));
    if has_vb {
        let vd = chart_vertex_descriptor();
        desc.setVertexDescriptor(Some(&vd));
    }
    let ca = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    ca.setPixelFormat(MTLPixelFormat::BGRA8Unorm_sRGB);
    ca.setWriteMask(MTLColorWriteMask::All);
    if premul {
        ca.setBlendingEnabled(true);
        ca.setSourceRGBBlendFactor(MTLBlendFactor::One);
        ca.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        ca.setRgbBlendOperation(MTLBlendOperation::Add);
        ca.setSourceAlphaBlendFactor(MTLBlendFactor::One);
        ca.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
        ca.setAlphaBlendOperation(MTLBlendOperation::Add);
    } else {
        ca.setBlendingEnabled(false);
    }
    if let Some(arch) = archive {
        let arr = NSArray::from_slice(&[arch]);
        desc.setBinaryArchives(Some(&arr));
    }
    Ok(desc)
}

pub(crate) fn compile_indices_parallel_with(
    indices: &[usize],
    compile_one: &(
         dyn Fn(usize) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, RenderError>
             + Sync
     ),
) -> Result<Vec<(usize, Retained<ProtocolObject<dyn MTLRenderPipelineState>>)>, RenderError> {
    let results: Vec<
        Result<(usize, Retained<ProtocolObject<dyn MTLRenderPipelineState>>), RenderError>,
    > = thread::scope(|scope| {
        let handles: Vec<_> = indices
            .iter()
            .map(|&idx| scope.spawn(move || compile_one(idx).map(|pso| (idx, pso))))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("metal pso compile thread"))
            .collect()
    });
    let mut out = Vec::with_capacity(indices.len());
    for item in results {
        out.push(item?);
    }
    Ok(out)
}

struct SyncBinaryArchive<'a>(&'a ProtocolObject<dyn MTLBinaryArchive>);

unsafe impl Sync for SyncBinaryArchive<'_> {}
unsafe impl Send for SyncBinaryArchive<'_> {}

pub(crate) fn compile_pso_from_descriptor(
    device: &ProtocolObject<dyn MTLDevice>,
    desc: &MTLRenderPipelineDescriptor,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, RenderError> {
    device
        .newRenderPipelineStateWithDescriptor_error(desc)
        .map_err(|e| pipeline_err(e.localizedDescription()))
}

pub(crate) fn compile_tier_psos_with(
    indices: &[usize],
    lib_a: &ProtocolObject<dyn MTLLibrary>,
    lib_b: Option<&ProtocolObject<dyn MTLLibrary>>,
    archive: Option<&ProtocolObject<dyn MTLBinaryArchive>>,
    create_pso: &(
         dyn Fn(
        &MTLRenderPipelineDescriptor,
    ) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, RenderError>
             + Sync
     ),
) -> Result<Vec<(usize, Retained<ProtocolObject<dyn MTLRenderPipelineState>>)>, RenderError> {
    let sync_archive = archive.map(SyncBinaryArchive);
    compile_indices_parallel_with(indices, &|idx| {
        let desc =
            build_pipeline_descriptor(idx, lib_a, lib_b, sync_archive.as_ref().map(|s| s.0))?;
        create_pso(&desc)
    })
}

fn compile_tier_psos(
    device: &ProtocolObject<dyn MTLDevice>,
    indices: &[usize],
    lib_a: &ProtocolObject<dyn MTLLibrary>,
    lib_b: Option<&ProtocolObject<dyn MTLLibrary>>,
    archive: Option<&ProtocolObject<dyn MTLBinaryArchive>>,
) -> Result<Vec<(usize, Retained<ProtocolObject<dyn MTLRenderPipelineState>>)>, RenderError> {
    compile_tier_psos_with(indices, lib_a, lib_b, archive, &|desc| {
        compile_pso_from_descriptor(device, desc)
    })
}

pub(crate) fn open_or_create_binary_archive_with(
    cache_path: Option<&Path>,
    exists: &mut dyn FnMut(&Path) -> bool,
    open_existing: &mut dyn FnMut(&Path) -> Option<Retained<ProtocolObject<dyn MTLBinaryArchive>>>,
    create_empty: &mut dyn FnMut() -> Option<Retained<ProtocolObject<dyn MTLBinaryArchive>>>,
) -> (Option<Retained<ProtocolObject<dyn MTLBinaryArchive>>>, bool) {
    if let Some(path) = cache_path
        && exists(path)
        && let Some(arch) = open_existing(path)
    {
        return (Some(arch), true);
    }
    (create_empty(), false)
}

fn open_or_create_binary_archive(
    device: &ProtocolObject<dyn MTLDevice>,
    cache_path: Option<&Path>,
) -> (Option<Retained<ProtocolObject<dyn MTLBinaryArchive>>>, bool) {
    open_or_create_binary_archive_with(
        cache_path,
        &mut |p| p.is_file(),
        &mut |p| {
            let ns_path = NSString::from_str(&p.to_string_lossy());
            let url = NSURL::fileURLWithPath(&ns_path);
            let desc = MTLBinaryArchiveDescriptor::new();
            desc.setUrl(Some(&url));
            device.newBinaryArchiveWithDescriptor_error(&desc).ok()
        },
        &mut || {
            let desc = MTLBinaryArchiveDescriptor::new();
            desc.setUrl(None);
            device.newBinaryArchiveWithDescriptor_error(&desc).ok()
        },
    )
}

pub(crate) fn create_pso_bank_with_cache(
    device: &Retained<ProtocolObject<dyn MTLDevice>>,
    cache_path: Option<PathBuf>,
) -> Result<PsoBank, RenderError> {
    create_pso_bank_with_ops(
        device,
        cache_path,
        &mut |dev| compile_library(dev, &tier_a_source()),
        &mut |dev, indices, lib_a, arch| compile_tier_psos(dev, indices, lib_a, None, arch),
        Box::new(|dev| compile_library(dev, &tier_b_source())),
        Box::new(|dev, indices, lib_a, lib_b, arch| {
            compile_tier_psos(dev, indices, lib_a, Some(lib_b), arch)
        }),
    )
}

pub(crate) fn populate_and_serialize_binary_archive_with(
    arch: &ProtocolObject<dyn MTLBinaryArchive>,
    path: &Path,
    lib_a: &ProtocolObject<dyn MTLLibrary>,
    lib_b: &ProtocolObject<dyn MTLLibrary>,
    add_fn: &mut dyn FnMut(
        &ProtocolObject<dyn MTLBinaryArchive>,
        &MTLRenderPipelineDescriptor,
    ) -> bool,
    serialize_fn: &mut dyn FnMut(
        &ProtocolObject<dyn MTLBinaryArchive>,
        &Path,
    ) -> Result<(), RenderError>,
) -> bool {
    for idx in 0..PSO_COUNT {
        let Ok(desc) = build_pipeline_descriptor(idx, lib_a, Some(lib_b), None) else {
            return false;
        };
        if !add_fn(arch, &desc) {
            return false;
        }
    }
    serialize_fn(arch, path).is_ok()
}

pub(crate) fn create_pso_bank_with_ops(
    device: &Retained<ProtocolObject<dyn MTLDevice>>,
    cache_path: Option<PathBuf>,
    compile_lib_a: &mut dyn FnMut(
        &ProtocolObject<dyn MTLDevice>,
    )
        -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, RenderError>,
    compile_tier_a: &mut dyn FnMut(
        &ProtocolObject<dyn MTLDevice>,
        &[usize],
        &ProtocolObject<dyn MTLLibrary>,
        Option<&ProtocolObject<dyn MTLBinaryArchive>>,
    ) -> Result<
        Vec<(usize, Retained<ProtocolObject<dyn MTLRenderPipelineState>>)>,
        RenderError,
    >,
    compile_lib_b: Box<
        dyn FnOnce(
                &ProtocolObject<dyn MTLDevice>,
            ) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, RenderError>
            + Send,
    >,
    compile_tier_b: Box<
        dyn FnOnce(
                &ProtocolObject<dyn MTLDevice>,
                &[usize],
                &ProtocolObject<dyn MTLLibrary>,
                &ProtocolObject<dyn MTLLibrary>,
                Option<&ProtocolObject<dyn MTLBinaryArchive>>,
            ) -> Result<
                Vec<(usize, Retained<ProtocolObject<dyn MTLRenderPipelineState>>)>,
                RenderError,
            > + Send,
    >,
) -> Result<PsoBank, RenderError> {
    let (archive, cache_hit) = open_or_create_binary_archive(device, cache_path.as_deref());
    let lib_a = compile_lib_a(device)?;
    let slots: Arc<[PsoSlotCell; PSO_COUNT]> =
        Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    for (idx, pso) in compile_tier_a(device, &TIER_A_PSOS, &lib_a, archive.as_deref())? {
        slots[idx].set(pso);
    }

    let bg_dev = Retained::clone(device);
    let bg_slots = Arc::clone(&slots);
    let bg_arch = archive.map(SendObj);
    let bg_handle = thread::Builder::new()
        .name(String::from("kytrix-metal-pso-bg"))
        .spawn(move || {
            let lib_b = compile_lib_b(&bg_dev)?;
            let arch_ref = bg_arch.as_ref().map(|a| &*a.0);
            for (idx, pso) in compile_tier_b(&bg_dev, &TIER_B_PSOS, &lib_a, &lib_b, arch_ref)? {
                bg_slots[idx].set(pso);
            }
            if !cache_hit && let (Some(arch), Some(path)) = (bg_arch, cache_path.as_deref()) {
                let _ = populate_and_serialize_binary_archive_with(
                    &arch.0,
                    path,
                    &lib_a,
                    &lib_b,
                    &mut |a, d| a.addRenderPipelineFunctionsWithDescriptor_error(d).is_ok(),
                    &mut serialize_binary_archive_atomic,
                );
            }
            Ok(())
        })
        .expect("spawn metal pso background compiler");

    Ok(PsoBank::from_split(slots, bg_handle, cache_hit))
}

#[cfg(test)]
pub(crate) fn create_all_pipelines_with(
    lib_a: &ProtocolObject<dyn MTLLibrary>,
    lib_b: &ProtocolObject<dyn MTLLibrary>,
    create_pso: &mut dyn FnMut(
        &MTLRenderPipelineDescriptor,
    ) -> Result<
        Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
        RenderError,
    >,
) -> Result<[Retained<ProtocolObject<dyn MTLRenderPipelineState>>; PSO_COUNT], RenderError> {
    let mut created = Vec::with_capacity(PSO_COUNT);
    for idx in 0..PSO_COUNT {
        let desc = build_pipeline_descriptor(idx, lib_a, Some(lib_b), None)?;
        created.push(create_pso(&desc)?);
    }
    let mut iter = created.into_iter();
    Ok(std::array::from_fn(|_| iter.next().expect("9 metal psos")))
}

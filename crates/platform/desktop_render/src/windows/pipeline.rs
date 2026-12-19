use std::{
    ffi::c_void,
    fs,
    mem::{ManuallyDrop, size_of},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

use sha2::{Digest, Sha256};
use windows::{
    Win32::{
        Foundation::FALSE,
        Graphics::{
            Direct3D::ID3DBlob,
            Direct3D12::{
                D3D_ROOT_SIGNATURE_VERSION_1_1, D3D12_BLEND_INV_SRC_ALPHA, D3D12_BLEND_ONE,
                D3D12_BLEND_OP_ADD, D3D12_BLEND_ZERO, D3D12_COLOR_WRITE_ENABLE_ALL,
                D3D12_COMPARISON_FUNC_NEVER, D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
                D3D12_CULL_MODE_NONE, D3D12_DEFAULT_DEPTH_BIAS, D3D12_DEFAULT_DEPTH_BIAS_CLAMP,
                D3D12_DEFAULT_SLOPE_SCALED_DEPTH_BIAS, D3D12_DEPTH_STENCIL_DESC,
                D3D12_FEATURE_DATA_SHADER_CACHE, D3D12_FEATURE_SHADER_CACHE, D3D12_FILL_MODE_SOLID,
                D3D12_FILTER_MIN_MAG_MIP_LINEAR, D3D12_GRAPHICS_PIPELINE_STATE_DESC,
                D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, D3D12_INPUT_ELEMENT_DESC,
                D3D12_INPUT_LAYOUT_DESC, D3D12_LOGIC_OP_NOOP,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RASTERIZER_DESC,
                D3D12_RENDER_TARGET_BLEND_DESC, D3D12_ROOT_CONSTANTS,
                D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_PARAMETER1,
                D3D12_ROOT_PARAMETER1_0, D3D12_ROOT_SIGNATURE_DESC1,
                D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
                D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
                D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS,
                D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS,
                D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS, D3D12_SHADER_BYTECODE,
                D3D12_SHADER_CACHE_SUPPORT_LIBRARY, D3D12_SHADER_VISIBILITY_ALL,
                D3D12_SHADER_VISIBILITY_PIXEL, D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK,
                D3D12_STATIC_SAMPLER_DESC, D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                D3D12_VERSIONED_ROOT_SIGNATURE_DESC, D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0,
                D3D12SerializeVersionedRootSignature, ID3D12Device, ID3D12Device1,
                ID3D12PipelineLibrary, ID3D12PipelineState, ID3D12RootSignature,
            },
            Dxgi::Common::{
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32G32_FLOAT,
                DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
            },
        },
    },
    core::{Interface, PCWSTR, s},
};

use crate::{error::RenderError, packet::GpuChartVertex};

pub(crate) fn pipeline_err(e: windows::core::Error) -> RenderError {
    RenderError::DeviceInit(e.to_string().into())
}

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

pub(crate) const ROOT_CONSTANT_DWORDS: u32 = 12;

const PSO_CACHE_MAGIC: &[u8; 8] = b"KXPSOLIB";
const PSO_CACHE_VERSION: u32 = 1;
const PSO_CACHE_HEADER_LEN: usize = 8 + 32;

const PSO_NAMES: [&str; PSO_COUNT] = [
    "quad",
    "tex",
    "chart",
    "chart_glow",
    "layer",
    "kawase_down",
    "bd_comp",
    "ambient",
    "brand_loader",
];

const VS_QUAD: &[u8] = include_bytes!("shaders/vs_quad.dxil");
const FS_QUAD: &[u8] = include_bytes!("shaders/fs_quad.dxil");
const VS_TEX: &[u8] = include_bytes!("shaders/vs_tex.dxil");
const FS_TEX: &[u8] = include_bytes!("shaders/fs_tex.dxil");
const VS_CHART: &[u8] = include_bytes!("shaders/vs_chart.dxil");
const FS_CHART: &[u8] = include_bytes!("shaders/fs_chart.dxil");
const VS_CHART_GLOW: &[u8] = include_bytes!("shaders/vs_chart_glow.dxil");
const FS_CHART_GLOW: &[u8] = include_bytes!("shaders/fs_chart_glow.dxil");
const VS_FULLSCREEN: &[u8] = include_bytes!("shaders/vs_fullscreen.dxil");
const FS_LAYER: &[u8] = include_bytes!("shaders/fs_layer.dxil");
const FS_KAWASE_DOWN: &[u8] = include_bytes!("shaders/fs_kawase_down.dxil");
const VS_BACKDROP_COMPOSITE: &[u8] = include_bytes!("shaders/vs_backdrop_composite.dxil");
const FS_BACKDROP_COMPOSITE: &[u8] = include_bytes!("shaders/fs_backdrop_composite.dxil");
const VS_AMBIENT: &[u8] = include_bytes!("shaders/vs_ambient.dxil");
const FS_AMBIENT: &[u8] = include_bytes!("shaders/fs_ambient.dxil");
const VS_BRAND_LOADER: &[u8] = include_bytes!("shaders/vs_brand_loader.dxil");
const FS_BRAND_LOADER: &[u8] = include_bytes!("shaders/fs_brand_loader.dxil");

const PSO_SPECS: [(&[u8], &[u8], bool, bool); PSO_COUNT] = [
    (VS_QUAD, FS_QUAD, false, true),
    (VS_TEX, FS_TEX, false, true),
    (VS_CHART, FS_CHART, true, true),
    (VS_CHART_GLOW, FS_CHART_GLOW, false, true),
    (VS_FULLSCREEN, FS_LAYER, false, true),
    (VS_FULLSCREEN, FS_KAWASE_DOWN, false, false),
    (VS_BACKDROP_COMPOSITE, FS_BACKDROP_COMPOSITE, false, true),
    (VS_AMBIENT, FS_AMBIENT, false, false),
    (VS_BRAND_LOADER, FS_BRAND_LOADER, false, true),
];

struct SendCom<T>(T);

unsafe impl<T> Send for SendCom<T> {}
unsafe impl<T> Sync for SendCom<T> {}

pub(crate) struct PsoSlotCell(OnceLock<SendCom<ID3D12PipelineState>>);

impl PsoSlotCell {
    pub(crate) const fn new() -> Self {
        Self(OnceLock::new())
    }

    fn get(&self) -> Option<&ID3D12PipelineState> {
        self.0.get().map(|v| &v.0)
    }

    pub(crate) fn set(&self, pso: ID3D12PipelineState) {
        let _ = self.0.set(SendCom(pso));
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
    pub(crate) fn from_ready(psos: [ID3D12PipelineState; PSO_COUNT], cache_hit: bool) -> Self {
        let slots: Arc<[PsoSlotCell; PSO_COUNT]> =
            Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
        for (idx, pso) in psos.into_iter().enumerate() {
            slots[idx].set(pso);
        }
        #[cfg(not(test))]
        let _ = cache_hit;
        Self {
            slots,
            bg_join: Mutex::new(None),
            bg_err: Mutex::new(None),
            #[cfg(test)]
            cache_hit,
        }
    }

    pub(crate) fn from_split(
        slots: Arc<[PsoSlotCell; PSO_COUNT]>,
        bg_handle: JoinHandle<Result<(), RenderError>>,
    ) -> Self {
        Self {
            slots,
            bg_join: Mutex::new(Some(bg_handle)),
            bg_err: Mutex::new(None),
            #[cfg(test)]
            cache_hit: false,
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
            let res = h.join().expect("pso worker thread");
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

    pub(crate) fn try_get(&self, idx: usize) -> Result<&ID3D12PipelineState, RenderError> {
        if let Some(pso) = self.slots[idx].get() {
            return Ok(pso);
        }
        self.wait_all_ready()?;
        self.slots[idx]
            .get()
            .ok_or_else(|| RenderError::DeviceInit("missing compiled pipeline state".into()))
    }
}

impl Drop for PsoBank {
    fn drop(&mut self) {
        let _ = self.wait_all_ready();
    }
}

pub(crate) fn serialize_root_sig_with(
    ser: &mut dyn FnMut(&mut Option<ID3DBlob>) -> windows::core::Result<()>,
) -> Result<ID3DBlob, RenderError> {
    let mut blob: Option<ID3DBlob> = None;
    ser(&mut blob).map_err(pipeline_err)?;
    blob.ok_or_else(|| RenderError::DeviceInit("missing root signature blob".into()))
}

pub(crate) fn create_universal_root_signature(
    device: &ID3D12Device,
) -> Result<ID3D12RootSignature, RenderError> {
    create_universal_root_signature_with(
        &mut |desc| {
            serialize_root_sig_with(&mut |blob| unsafe {
                D3D12SerializeVersionedRootSignature(desc, blob, None)
            })
        },
        &mut |bytes| unsafe { device.CreateRootSignature(0, bytes) }.map_err(pipeline_err),
    )
}

pub(crate) fn create_universal_root_signature_with(
    serialize: &mut dyn FnMut(
        &D3D12_VERSIONED_ROOT_SIGNATURE_DESC,
    ) -> Result<ID3DBlob, RenderError>,
    create: &mut dyn FnMut(&[u8]) -> Result<ID3D12RootSignature, RenderError>,
) -> Result<ID3D12RootSignature, RenderError> {
    let param = D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Constants: D3D12_ROOT_CONSTANTS {
                ShaderRegister: 0,
                RegisterSpace: 0,
                Num32BitValues: ROOT_CONSTANT_DWORDS,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let sampler = D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        BorderColor: D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK,
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
        ShaderRegister: 0,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
    };
    let flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
        | D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS
        | D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS;
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: 1,
                pParameters: &param,
                NumStaticSamplers: 1,
                pStaticSamplers: &sampler,
                Flags: flags,
            },
        },
    };
    let blob = serialize(&desc)?;
    let bytes = unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    };
    create(bytes)
}

fn shader_bytecode(bytes: &[u8]) -> D3D12_SHADER_BYTECODE {
    D3D12_SHADER_BYTECODE {
        pShaderBytecode: bytes.as_ptr().cast(),
        BytecodeLength: bytes.len(),
    }
}

fn rt_blend(premultiplied: bool) -> D3D12_RENDER_TARGET_BLEND_DESC {
    D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: premultiplied.into(),
        LogicOpEnable: FALSE,
        SrcBlend: D3D12_BLEND_ONE,
        DestBlend: if premultiplied {
            D3D12_BLEND_INV_SRC_ALPHA
        } else {
            D3D12_BLEND_ZERO
        },
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: D3D12_BLEND_ONE,
        DestBlendAlpha: if premultiplied {
            D3D12_BLEND_INV_SRC_ALPHA
        } else {
            D3D12_BLEND_ZERO
        },
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        LogicOp: D3D12_LOGIC_OP_NOOP,
        RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
    }
}

fn chart_input_elements() -> [D3D12_INPUT_ELEMENT_DESC; 4] {
    const _: () = assert!(size_of::<GpuChartVertex>() == 32);
    [
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: s!("POSITION"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: s!("COLOR"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 8,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: s!("TEXCOORD"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 24,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: s!("TEXCOORD"),
            SemanticIndex: 1,
            Format: DXGI_FORMAT_R32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 28,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
    ]
}

fn with_pso_desc<R>(
    idx: usize,
    root_sig: &ID3D12RootSignature,
    f: impl FnOnce(&D3D12_GRAPHICS_PIPELINE_STATE_DESC) -> R,
) -> R {
    let chart_elems = chart_input_elements();
    let (vs, ps, has_vb, premul) = PSO_SPECS[idx];
    let mut rtv_formats = [DXGI_FORMAT_UNKNOWN; 8];
    rtv_formats[0] = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        pRootSignature: ManuallyDrop::new(Some(root_sig.clone())),
        VS: shader_bytecode(vs),
        PS: shader_bytecode(ps),
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            FrontCounterClockwise: FALSE,
            DepthBias: D3D12_DEFAULT_DEPTH_BIAS,
            DepthBiasClamp: D3D12_DEFAULT_DEPTH_BIAS_CLAMP,
            SlopeScaledDepthBias: D3D12_DEFAULT_SLOPE_SCALED_DEPTH_BIAS,
            DepthClipEnable: FALSE,
            MultisampleEnable: FALSE,
            AntialiasedLineEnable: FALSE,
            ForcedSampleCount: 0,
            ConservativeRaster: D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
        },
        DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
            DepthEnable: FALSE,
            StencilEnable: FALSE,
            ..Default::default()
        },
        InputLayout: if has_vb {
            D3D12_INPUT_LAYOUT_DESC {
                pInputElementDescs: chart_elems.as_ptr(),
                NumElements: chart_elems.len() as u32,
            }
        } else {
            D3D12_INPUT_LAYOUT_DESC::default()
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        RTVFormats: rtv_formats,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    desc.BlendState.RenderTarget[0] = rt_blend(premul);
    let out = f(&desc);
    unsafe {
        ManuallyDrop::drop(&mut desc.pRootSignature);
    }
    out
}

pub(crate) fn compute_pso_cache_digest(adapter_key: [u32; 4]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(PSO_CACHE_VERSION.to_le_bytes());
    for word in adapter_key {
        hasher.update(word.to_le_bytes());
    }
    for &(vs, ps, has_vb, premul) in &PSO_SPECS {
        hasher.update((vs.len() as u64).to_le_bytes());
        hasher.update(vs);
        hasher.update((ps.len() as u64).to_le_bytes());
        hasher.update(ps);
        hasher.update([u8::from(has_vb), u8::from(premul)]);
    }
    hasher.finalize().into()
}

pub(crate) fn encode_pso_cache_file(digest: &[u8; 32], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PSO_CACHE_HEADER_LEN + payload.len());
    out.extend_from_slice(PSO_CACHE_MAGIC);
    out.extend_from_slice(digest);
    out.extend_from_slice(payload);
    out
}

pub(crate) fn decode_pso_cache_file<'a>(
    raw: &'a [u8],
    expected_digest: &[u8; 32],
) -> Option<&'a [u8]> {
    if raw.len() <= PSO_CACHE_HEADER_LEN {
        return None;
    }
    if &raw[..8] != PSO_CACHE_MAGIC || &raw[8..PSO_CACHE_HEADER_LEN] != expected_digest {
        return None;
    }
    Some(&raw[PSO_CACHE_HEADER_LEN..])
}

pub(crate) fn default_pso_cache_path() -> Option<PathBuf> {
    pso_cache_path_from_base(std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
}

pub(crate) fn pso_cache_path_from_base(base: Option<PathBuf>) -> Option<PathBuf> {
    base.map(|dir| dir.join("Kytrix").join("cache").join("d3d12_pso_v1.bin"))
}

static PSO_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn write_pso_cache_atomic_with(
    path: &Path,
    bytes: &[u8],
    mkdir: &mut dyn FnMut(&Path) -> std::io::Result<()>,
    write: &mut dyn FnMut(&Path, &[u8]) -> std::io::Result<()>,
    rename: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        mkdir(parent)?;
    }
    let seq = PSO_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    write(&tmp, bytes)?;
    rename(&tmp, path)
}

pub(crate) fn write_pso_cache_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_pso_cache_atomic_with(
        path,
        bytes,
        &mut |p| fs::create_dir_all(p),
        &mut |p, b| fs::write(p, b),
        &mut |a, b| fs::rename(a, b),
    )
}

pub(crate) fn device_supports_pipeline_library(device: &ID3D12Device) -> bool {
    let mut data = D3D12_FEATURE_DATA_SHADER_CACHE::default();
    let ok = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_SHADER_CACHE,
            (&raw mut data).cast::<c_void>(),
            size_of::<D3D12_FEATURE_DATA_SHADER_CACHE>() as u32,
        )
    }
    .is_ok();
    ok && (data.SupportFlags.0 & D3D12_SHADER_CACHE_SUPPORT_LIBRARY.0) != 0
}

fn wide_name(name: &str) -> Vec<u16> {
    name.encode_utf16().chain([0]).collect()
}

pub(crate) fn try_load_psos_from_library_with(
    supported: bool,
    payload: &[u8],
    make_lib: &mut dyn FnMut(&[u8]) -> Option<ID3D12PipelineLibrary>,
    load_one: &mut dyn FnMut(&ID3D12PipelineLibrary, usize, PCWSTR) -> Option<ID3D12PipelineState>,
) -> Option<[ID3D12PipelineState; PSO_COUNT]> {
    if !supported || payload.is_empty() {
        return None;
    }
    let lib = make_lib(payload)?;
    let mut loaded = Vec::with_capacity(PSO_COUNT);
    for (idx, name) in PSO_NAMES.iter().enumerate() {
        let wname = wide_name(name);
        loaded.push(load_one(&lib, idx, PCWSTR(wname.as_ptr()))?);
    }
    let mut iter = loaded.into_iter();
    Some(std::array::from_fn(|_| iter.next().expect("9 psos")))
}

pub(crate) fn try_load_psos_from_library(
    device: &ID3D12Device,
    root_sig: &ID3D12RootSignature,
    payload: &[u8],
) -> Option<[ID3D12PipelineState; PSO_COUNT]> {
    try_load_psos_from_library_with(
        device_supports_pipeline_library(device),
        payload,
        &mut |bytes| {
            device
                .cast::<ID3D12Device1>()
                .and_then(|dev1| unsafe { dev1.CreatePipelineLibrary(bytes) })
                .ok()
        },
        &mut |lib, idx, wname| {
            with_pso_desc(idx, root_sig, |desc| unsafe {
                lib.LoadGraphicsPipeline(wname, desc)
            })
            .ok()
        },
    )
}

pub(crate) fn serialize_psos_to_library_with(
    supported: bool,
    make_empty_lib: &mut dyn FnMut() -> Option<ID3D12PipelineLibrary>,
    store_one: &mut dyn FnMut(&ID3D12PipelineLibrary, usize, PCWSTR) -> bool,
    serialize: &mut dyn FnMut(&ID3D12PipelineLibrary, &mut [u8]) -> bool,
) -> Option<Vec<u8>> {
    if !supported {
        return None;
    }
    let lib = make_empty_lib()?;
    for (idx, name) in PSO_NAMES.iter().enumerate() {
        let wname = wide_name(name);
        if !store_one(&lib, idx, PCWSTR(wname.as_ptr())) {
            return None;
        }
    }
    let size = unsafe { lib.GetSerializedSize() };
    let mut buf = vec![0u8; size];
    serialize(&lib, &mut buf).then_some(buf)
}

pub(crate) fn serialize_psos_to_library(
    device: &ID3D12Device,
    psos: &[&ID3D12PipelineState; PSO_COUNT],
) -> Option<Vec<u8>> {
    serialize_psos_to_library_with(
        device_supports_pipeline_library(device),
        &mut || {
            device
                .cast::<ID3D12Device1>()
                .and_then(|dev1| unsafe { dev1.CreatePipelineLibrary(&[]) })
                .ok()
        },
        &mut |lib, idx, wname| unsafe { lib.StorePipeline(wname, psos[idx]) }.is_ok(),
        &mut |lib, buf| unsafe { lib.Serialize(buf) }.is_ok(),
    )
}

pub(crate) fn compile_indices_parallel_with(
    indices: &[usize],
    compile_one: &(dyn Fn(usize) -> Result<ID3D12PipelineState, RenderError> + Sync),
) -> Result<Vec<(usize, ID3D12PipelineState)>, RenderError> {
    let results: Vec<Result<(usize, SendCom<ID3D12PipelineState>), RenderError>> =
        thread::scope(|scope| {
            let handles: Vec<_> = indices
                .iter()
                .map(|&idx| scope.spawn(move || compile_one(idx).map(|pso| (idx, SendCom(pso)))))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("pso compile thread"))
                .collect()
        });
    let mut out = Vec::with_capacity(indices.len());
    for item in results {
        let (idx, pso) = item?;
        out.push((idx, pso.0));
    }
    Ok(out)
}

fn compile_indices_parallel(
    device: &ID3D12Device,
    root_sig: &ID3D12RootSignature,
    indices: &[usize],
) -> Result<Vec<(usize, ID3D12PipelineState)>, RenderError> {
    let dev_wrap = SendCom(device.clone());
    let rs_wrap = SendCom(root_sig.clone());
    compile_indices_parallel_with(indices, &move |idx| {
        with_pso_desc(idx, &rs_wrap.0, |desc| {
            unsafe { dev_wrap.0.CreateGraphicsPipelineState(desc) }.map_err(pipeline_err)
        })
    })
}

pub(crate) fn create_pso_bank_with_cache(
    device: &ID3D12Device,
    root_sig: &ID3D12RootSignature,
    adapter_key: [u32; 4],
    cache_path: Option<PathBuf>,
) -> Result<PsoBank, RenderError> {
    let dev_wrap = SendCom(device.clone());
    let rs_wrap = SendCom(root_sig.clone());
    create_pso_bank_with_ops(
        device,
        root_sig,
        adapter_key,
        cache_path,
        &mut |indices| compile_indices_parallel(device, root_sig, indices),
        Box::new(move |indices| compile_indices_parallel(&dev_wrap.0, &rs_wrap.0, indices)),
    )
}

pub(crate) fn create_pso_bank_with_ops(
    device: &ID3D12Device,
    root_sig: &ID3D12RootSignature,
    adapter_key: [u32; 4],
    cache_path: Option<PathBuf>,
    compile_tier_a: &mut dyn FnMut(
        &[usize],
    ) -> Result<Vec<(usize, ID3D12PipelineState)>, RenderError>,
    compile_tier_b: Box<
        dyn FnOnce(&[usize]) -> Result<Vec<(usize, ID3D12PipelineState)>, RenderError> + Send,
    >,
) -> Result<PsoBank, RenderError> {
    let digest = compute_pso_cache_digest(adapter_key);
    if let Some(path) = cache_path.as_deref()
        && let Ok(raw) = fs::read(path)
        && let Some(payload) = decode_pso_cache_file(&raw, &digest)
        && let Some(loaded) = try_load_psos_from_library(device, root_sig, payload)
    {
        return Ok(PsoBank::from_ready(loaded, true));
    }

    let slots: Arc<[PsoSlotCell; PSO_COUNT]> =
        Arc::new(std::array::from_fn(|_| PsoSlotCell::new()));
    for (idx, pso) in compile_tier_a(&TIER_A_PSOS)? {
        slots[idx].set(pso);
    }

    let bg_dev = SendCom(device.clone());
    let bg_slots = Arc::clone(&slots);
    let bg_handle = thread::Builder::new()
        .name(String::from("kytrix-d3d12-pso-bg"))
        .spawn(move || {
            let compiled = compile_tier_b(&TIER_B_PSOS)?;
            for (idx, pso) in compiled {
                bg_slots[idx].set(pso);
            }
            if let Some(path) = cache_path.as_deref() {
                let pso_refs: [&ID3D12PipelineState; PSO_COUNT] =
                    std::array::from_fn(|i| bg_slots[i].get().expect("all 9 psos populated"));
                let _ = serialize_psos_to_library(&bg_dev.0, &pso_refs).map(|payload| {
                    let file_bytes = encode_pso_cache_file(&digest, &payload);
                    write_pso_cache_atomic(path, &file_bytes)
                });
            }
            Ok(())
        })
        .expect("spawn pso background compiler");

    Ok(PsoBank::from_split(slots, bg_handle))
}

#[cfg(test)]
pub(crate) fn create_all_pipelines_with(
    root_sig: &ID3D12RootSignature,
    create_pso: &mut dyn FnMut(
        &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    ) -> Result<ID3D12PipelineState, RenderError>,
) -> Result<[ID3D12PipelineState; PSO_COUNT], RenderError> {
    let mut created = Vec::with_capacity(PSO_COUNT);
    for idx in 0..PSO_COUNT {
        let pso = with_pso_desc(idx, root_sig, |desc| create_pso(desc))?;
        created.push(pso);
    }
    let mut iter = created.into_iter();
    Ok(std::array::from_fn(|_| iter.next().expect("9 psos")))
}

use std::{ffi::CStr, mem::ManuallyDrop, path::PathBuf};

use windows::{
    Win32::Graphics::{
        Direct3D::{
            D3D_PRIMITIVE_TOPOLOGY, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
            D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, ID3DBlob,
        },
        Direct3D12::*,
        Dxgi::Common::{
            DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_R8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32_FLOAT,
            DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
        },
    },
    core::PCSTR,
};

use crate::{
    error::EngineError,
    paint::{
        atlas::AtlasKind,
        geometry::{GeometryId, GeometryPipeline, IndexType, Topology},
    },
    render::{
        frame::MAX_FRAMES_IN_FLIGHT, retire::GpuResourceHandle, windows::device::init_error_from,
    },
};

const SLOT_SRVS: u32 = 5;
const SLOT_COUNT: u32 = MAX_FRAMES_IN_FLIGHT as u32;
pub(crate) const LAYER_SRVS: u32 = 16;
const WINDOW_SRVS: u32 = SLOT_SRVS * SLOT_COUNT + LAYER_SRVS;
const ATLAS_SRVS: u32 = 3;
pub(crate) const ATLAS_GENERATIONS: u8 = 2;
const ATLAS_DESCRIPTORS: u32 = ATLAS_SRVS * ATLAS_GENERATIONS as u32;

const ROOT_PUSH_DWORDS: u32 = 32;
const SRV_HEAP_CAPACITY: u32 = 2048;
pub(crate) const MAX_WINDOWS: u32 = (SRV_HEAP_CAPACITY - ATLAS_DESCRIPTORS) / WINDOW_SRVS;

const QUAD_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/quad.vs.dxil"));
const QUAD_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/quad.ps.dxil"));
const QUAD_RUN_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/quad_run.vs.dxil"));
const QUAD_RUN_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/quad_run.ps.dxil"));
const LAYER_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/layer.vs.dxil"));
const LAYER_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/layer.ps.dxil"));
const GEOMETRY_VS_UI: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/shaders/geometry.vs_ui.dxil"));
const GEOMETRY_VS_TEXTURED: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/shaders/geometry.vs_textured.dxil"
));
const GEOMETRY_PS_UI: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/shaders/geometry.ps_ui.dxil"));
const GEOMETRY_PS_IMAGE: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/shaders/geometry.ps_textured_image.dxil"
));
const GEOMETRY_PS_GLYPH: &[u8] = include_bytes!(concat!(
    env!("OUT_DIR"),
    "/shaders/geometry.ps_textured_glyph.dxil"
));

fn shader(bytes: &'static [u8], name: &'static str) -> Result<&'static [u8], EngineError> {
    if bytes.starts_with(b"DXBC") {
        Ok(bytes)
    } else {
        Err(EngineError::ShaderLoad {
            target: "dxil",
            path: PathBuf::from(concat!(env!("OUT_DIR"), "/shaders/")).join(name),
        })
    }
}

pub(crate) struct Pipeline {
    root_signature: ID3D12RootSignature,
    quad: ID3D12PipelineState,
    quad_run: ID3D12PipelineState,
    layer: ID3D12PipelineState,
    geometry_ui: ID3D12PipelineState,
    geometry_image: ID3D12PipelineState,
    geometry_glyph: ID3D12PipelineState,
}

impl Pipeline {
    pub(crate) fn new(device: &ID3D12Device) -> Result<Self, EngineError> {
        let quad_vs = shader(QUAD_VS, "quad.vs.dxil")?;
        let quad_ps = shader(QUAD_PS, "quad.ps.dxil")?;

        let quad_run_vs = shader(QUAD_RUN_VS, "quad_run.vs.dxil")?;
        let quad_run_ps = shader(QUAD_RUN_PS, "quad_run.ps.dxil")?;

        let layer_vs = shader(LAYER_VS, "layer.vs.dxil")?;
        let layer_ps = shader(LAYER_PS, "layer.ps.dxil")?;
        let geometry_vs_ui = shader(GEOMETRY_VS_UI, "geometry.vs_ui.dxil")?;
        let geometry_vs_textured = shader(GEOMETRY_VS_TEXTURED, "geometry.vs_textured.dxil")?;
        let geometry_ps_ui = shader(GEOMETRY_PS_UI, "geometry.ps_ui.dxil")?;
        let geometry_ps_image = shader(GEOMETRY_PS_IMAGE, "geometry.ps_textured_image.dxil")?;
        let geometry_ps_glyph = shader(GEOMETRY_PS_GLYPH, "geometry.ps_textured_glyph.dxil")?;
        let root_signature = unsafe { build_root_signature(device) }?;

        let quad = unsafe {
            create_pipeline_state(
                device,
                &root_signature,
                quad_vs,
                quad_ps,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                None,
            )
        }?;
        let quad_run = unsafe {
            create_pipeline_state(
                device,
                &root_signature,
                quad_run_vs,
                quad_run_ps,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                None,
            )
        }?;
        let layer = unsafe {
            create_pipeline_state(
                device,
                &root_signature,
                layer_vs,
                layer_ps,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                None,
            )
        }?;
        let ui_layout = [
            input_element(c"POSITION", DXGI_FORMAT_R32G32_FLOAT, 0, 0),
            input_element(c"TEXCOORD", DXGI_FORMAT_R32_FLOAT, 0, 8),
        ];
        let geometry_ui = unsafe {
            create_pipeline_state(
                device,
                &root_signature,
                geometry_vs_ui,
                geometry_ps_ui,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                Some(&ui_layout),
            )
        }?;
        let textured_layout = [
            input_element(c"POSITION", DXGI_FORMAT_R32G32_FLOAT, 0, 0),
            input_element(c"TEXCOORD", DXGI_FORMAT_R32G32_FLOAT, 0, 8),
        ];
        let geometry_image = unsafe {
            create_pipeline_state(
                device,
                &root_signature,
                geometry_vs_textured,
                geometry_ps_image,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                Some(&textured_layout),
            )
        }?;
        let geometry_glyph = unsafe {
            create_pipeline_state(
                device,
                &root_signature,
                geometry_vs_textured,
                geometry_ps_glyph,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                Some(&textured_layout),
            )
        }?;

        Ok(Self {
            root_signature,
            quad,
            quad_run,
            layer,
            geometry_ui,
            geometry_image,
            geometry_glyph,
        })
    }

    pub(crate) fn root_signature(&self) -> &ID3D12RootSignature {
        &self.root_signature
    }

    pub(crate) fn quad(&self) -> &ID3D12PipelineState {
        &self.quad
    }

    pub(crate) fn quad_run(&self) -> &ID3D12PipelineState {
        &self.quad_run
    }

    pub(crate) fn layer(&self) -> &ID3D12PipelineState {
        &self.layer
    }

    pub(crate) fn geometry(&self, pipeline: GeometryPipeline) -> &ID3D12PipelineState {
        match pipeline {
            GeometryPipeline::Ui => &self.geometry_ui,
            GeometryPipeline::Textured { atlas } => match atlas {
                AtlasKind::Glyph | AtlasKind::ColorGlyph => &self.geometry_glyph,
                AtlasKind::Image => &self.geometry_image,
            },
        }
    }
}

pub(crate) struct SrvHeap {
    heap: ID3D12DescriptorHeap,
    descriptor_size: u32,
}

impl SrvHeap {
    pub(crate) fn new(device: &ID3D12Device) -> Result<Self, EngineError> {
        let heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: SRV_HEAP_CAPACITY,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        }
        .map_err(|error| init_error_from("CreateDescriptorHeap(CBV_SRV_UAV)", error))?;
        let descriptor_size = unsafe {
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
        };
        Ok(Self {
            heap,
            descriptor_size,
        })
    }

    pub(crate) fn heap(&self) -> &ID3D12DescriptorHeap {
        &self.heap
    }

    pub(crate) fn atlas_table(&self, generation: u8) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        debug_assert!(
            generation < ATLAS_GENERATIONS,
            "atlas generation out of range"
        );
        self.gpu_handle(u32::from(generation) * ATLAS_SRVS)
    }

    pub(crate) fn slot_table(&self, window_base: u32, slot: usize) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        self.gpu_handle(window_base + slot as u32 * SLOT_SRVS)
    }

    pub(crate) fn layer_table(&self, window_base: u32, index: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        debug_assert!(index < LAYER_SRVS, "layer descriptor index out of range");
        self.gpu_handle(window_base + SLOT_SRVS * SLOT_COUNT + index)
    }

    pub(crate) fn write_layer(
        &self,
        device: &ID3D12Device,
        window_base: u32,
        index: u32,
        texture: &ID3D12Resource,
    ) {
        debug_assert!(index < LAYER_SRVS, "layer descriptor index out of range");
        let descriptor = self.cpu_handle(window_base + SLOT_SRVS * SLOT_COUNT + index);
        unsafe {
            device.CreateShaderResourceView(texture, Some(&layer_srv()), descriptor);
        }
    }

    pub(crate) fn write_slot(
        &self,
        device: &ID3D12Device,
        window_base: u32,
        slot: usize,
        instances: &ID3D12Resource,
        instance_count: u32,
        clips: &ID3D12Resource,
        clip_count: u32,
        runs: &ID3D12Resource,
        run_count: u32,
        quads: &ID3D12Resource,
        quad_count: u32,
        palette: &ID3D12Resource,
        palette_count: u32,
    ) {
        let instances_srv = buffer_srv(
            instance_count.max(1),
            u32::try_from(crate::paint::instance::PRIMITIVE_BYTES).unwrap_or(u32::MAX),
        );
        let clips_srv = buffer_srv(clip_count.max(1), 48);
        let runs_srv = buffer_srv(
            run_count.max(1),
            u32::try_from(crate::paint::instance::GLYPH_RUN_BYTES).unwrap_or(u32::MAX),
        );
        let quads_srv = buffer_srv(
            quad_count.max(1),
            u32::try_from(crate::paint::instance::GLYPH_QUAD_BYTES).unwrap_or(u32::MAX),
        );
        let palette_srv = buffer_srv(palette_count.max(8), 16);
        let first = window_base + slot as u32 * SLOT_SRVS;
        unsafe {
            device.CreateShaderResourceView(
                instances,
                Some(&instances_srv),
                self.cpu_handle(first),
            );
            device.CreateShaderResourceView(clips, Some(&clips_srv), self.cpu_handle(first + 1));
            device.CreateShaderResourceView(runs, Some(&runs_srv), self.cpu_handle(first + 2));
            device.CreateShaderResourceView(quads, Some(&quads_srv), self.cpu_handle(first + 3));
            device.CreateShaderResourceView(
                palette,
                Some(&palette_srv),
                self.cpu_handle(first + 4),
            );
        }
    }

    pub(crate) fn write_atlas(
        &self,
        device: &ID3D12Device,
        generation: u8,
        kind: AtlasKind,
        texture: &ID3D12Resource,
        layers: u32,
    ) {
        debug_assert!(
            generation < ATLAS_GENERATIONS,
            "atlas generation out of range"
        );
        let srv = texture_srv(kind, layers);
        let index = u32::from(generation) * ATLAS_SRVS + kind.index();
        unsafe {
            device.CreateShaderResourceView(texture, Some(&srv), self.cpu_handle(index));
        }
    }

    fn cpu_handle(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        let base = unsafe { self.heap.GetCPUDescriptorHandleForHeapStart() };
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: base.ptr + (self.descriptor_size * index) as usize,
        }
    }

    fn gpu_handle(&self, index: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        let base = unsafe { self.heap.GetGPUDescriptorHandleForHeapStart() };
        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: base.ptr + u64::from(self.descriptor_size) * u64::from(index),
        }
    }
}

pub(crate) struct DescriptorArena {
    next: u32,
    free: Vec<u32>,
}

impl DescriptorArena {
    pub(crate) const fn new() -> Self {
        Self {
            next: 0,
            free: Vec::new(),
        }
    }

    pub(crate) fn allocate(&mut self) -> Option<u32> {
        if let Some(index) = self.free.pop() {
            return Some(ATLAS_DESCRIPTORS + index * WINDOW_SRVS);
        }
        if self.next < MAX_WINDOWS {
            let index = self.next;
            self.next += 1;
            return Some(ATLAS_DESCRIPTORS + index * WINDOW_SRVS);
        }
        None
    }

    pub(crate) fn free(&mut self, base: u32) {
        debug_assert!(base >= ATLAS_DESCRIPTORS);
        debug_assert_eq!(
            (base - ATLAS_DESCRIPTORS) % WINDOW_SRVS,
            0,
            "window descriptor base must be aligned"
        );
        self.free.push((base - ATLAS_DESCRIPTORS) / WINDOW_SRVS);
    }
}
fn buffer_srv(num_elements: u32, stride: u32) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_UNKNOWN,
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                FirstElement: 0,
                NumElements: num_elements,
                StructureByteStride: stride,
                Flags: D3D12_BUFFER_SRV_FLAG_NONE,
            },
        },
    }
}

fn texture_srv(kind: AtlasKind, layers: u32) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: match kind {
            AtlasKind::Glyph => DXGI_FORMAT_R8_UNORM,
            AtlasKind::Image => DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            AtlasKind::ColorGlyph => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        },
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2DArray: D3D12_TEX2D_ARRAY_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
                FirstArraySlice: 0,
                ArraySize: layers,
                PlaneSlice: 0,
                ResourceMinLODClamp: 0.0,
            },
        },
    }
}

fn layer_srv() -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
                PlaneSlice: 0,
                ResourceMinLODClamp: 0.0,
            },
        },
    }
}

fn input_element(
    name: &'static CStr,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    slot: u32,
    offset: u32,
) -> D3D12_INPUT_ELEMENT_DESC {
    D3D12_INPUT_ELEMENT_DESC {
        SemanticName: PCSTR::from_raw(name.as_ptr().cast()),
        SemanticIndex: 0,
        Format: format,
        InputSlot: slot,
        AlignedByteOffset: offset,
        InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
        InstanceDataStepRate: 0,
    }
}

unsafe fn build_root_signature(device: &ID3D12Device) -> Result<ID3D12RootSignature, EngineError> {
    let ranges = [
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: SLOT_SRVS,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        },
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: ATLAS_SRVS,
            BaseShaderRegister: SLOT_SRVS,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        },
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: SLOT_SRVS + ATLAS_SRVS,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        },
    ];

    let mut parameters = [D3D12_ROOT_PARAMETER::default(); 7];
    parameters[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    parameters[0].Anonymous = D3D12_ROOT_PARAMETER_0 {
        Constants: D3D12_ROOT_CONSTANTS {
            ShaderRegister: 0,
            RegisterSpace: 0,
            Num32BitValues: ROOT_PUSH_DWORDS,
        },
    };
    parameters[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    parameters[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    parameters[1].Anonymous = D3D12_ROOT_PARAMETER_0 {
        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
            NumDescriptorRanges: 1,
            pDescriptorRanges: &ranges[0],
        },
    };
    parameters[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    parameters[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    parameters[2].Anonymous = D3D12_ROOT_PARAMETER_0 {
        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
            NumDescriptorRanges: 1,
            pDescriptorRanges: &ranges[1],
        },
    };
    parameters[2].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    parameters[3].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    parameters[3].Anonymous = D3D12_ROOT_PARAMETER_0 {
        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
            NumDescriptorRanges: 1,
            pDescriptorRanges: &ranges[2],
        },
    };
    parameters[3].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    parameters[4].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
    parameters[4].Anonymous = D3D12_ROOT_PARAMETER_0 {
        Descriptor: D3D12_ROOT_DESCRIPTOR {
            ShaderRegister: 9,
            RegisterSpace: 0,
        },
    };
    parameters[4].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    parameters[5].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
    parameters[5].Anonymous = D3D12_ROOT_PARAMETER_0 {
        Descriptor: D3D12_ROOT_DESCRIPTOR {
            ShaderRegister: 10,
            RegisterSpace: 0,
        },
    };
    parameters[5].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    parameters[6].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
    parameters[6].Anonymous = D3D12_ROOT_PARAMETER_0 {
        Descriptor: D3D12_ROOT_DESCRIPTOR {
            ShaderRegister: 11,
            RegisterSpace: 0,
        },
    };
    parameters[6].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;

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
        MaxLOD: 0.0,
        ShaderRegister: 0,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
    };

    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: parameters.len() as u32,
        pParameters: parameters.as_ptr(),
        NumStaticSamplers: 1,
        pStaticSamplers: &sampler,
        Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };

    let mut blob: Option<ID3DBlob> = None;
    let mut error_blob: Option<ID3DBlob> = None;
    unsafe {
        D3D12SerializeRootSignature(
            &desc,
            D3D_ROOT_SIGNATURE_VERSION_1_0,
            &mut blob,
            Some(&mut error_blob),
        )
    }
    .map_err(|error| init_error_from("D3D12SerializeRootSignature", error))?;
    let blob = blob.ok_or_else(|| EngineError::AppInit {
        detail: smol_str::SmolStr::new_static("d3d12 SerializeRootSignature returned no blob"),
    })?;
    let bytes = unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    };
    let _ = error_blob;
    unsafe { device.CreateRootSignature(0, bytes) }
        .map_err(|error| init_error_from("CreateRootSignature", error))
}

unsafe fn create_pipeline_state(
    device: &ID3D12Device,
    root_signature: &ID3D12RootSignature,
    vertex: &'static [u8],
    pixel: &'static [u8],
    topology: D3D12_PRIMITIVE_TOPOLOGY_TYPE,
    layout: Option<&[D3D12_INPUT_ELEMENT_DESC]>,
) -> Result<ID3D12PipelineState, EngineError> {
    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: true.into(),
        LogicOpEnable: false.into(),
        SrcBlend: D3D12_BLEND_ONE,
        DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: D3D12_BLEND_ONE,
        DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        LogicOp: D3D12_LOGIC_OP_NOOP,
        RenderTargetWriteMask: 0x0F,
    };
    let depth = D3D12_DEPTH_STENCIL_DESC {
        DepthEnable: false.into(),
        StencilEnable: false.into(),
        DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        ..D3D12_DEPTH_STENCIL_DESC::default()
    };
    let mut rtv_formats = [DXGI_FORMAT_UNKNOWN; 8];
    rtv_formats[0] = DXGI_FORMAT_B8G8R8A8_UNORM_SRGB;
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        pRootSignature: ManuallyDrop::new(Some(root_signature.clone())),
        VS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: vertex.as_ptr().cast(),
            BytecodeLength: vertex.len(),
        },
        PS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: pixel.as_ptr().cast(),
            BytecodeLength: pixel.len(),
        },
        BlendState: blend,
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            FrontCounterClockwise: false.into(),
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: true.into(),
            MultisampleEnable: false.into(),
            AntialiasedLineEnable: false.into(),
            ForcedSampleCount: 0,
            ConservativeRaster: D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
        },
        DepthStencilState: depth,
        InputLayout: match layout {
            Some(elements) => D3D12_INPUT_LAYOUT_DESC {
                pInputElementDescs: elements.as_ptr(),
                NumElements: elements.len() as u32,
            },
            None => D3D12_INPUT_LAYOUT_DESC::default(),
        },
        IBStripCutValue: D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED,
        PrimitiveTopologyType: topology,
        NumRenderTargets: 1,
        RTVFormats: rtv_formats,
        DSVFormat: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..D3D12_GRAPHICS_PIPELINE_STATE_DESC::default()
    };
    let state = unsafe { device.CreateGraphicsPipelineState(&desc) }
        .map_err(|error| init_error_from("CreateGraphicsPipelineState", error));
    unsafe { ManuallyDrop::drop(&mut desc.pRootSignature) };
    state
}

pub(crate) struct GeometryEntry {
    vertex_offset: u32,
    vertex_len: u32,
    vertex_stride: u32,
    index_offset: u32,
    index_len: u32,
    index_type: IndexType,
    index_count: u32,
    topology: D3D_PRIMITIVE_TOPOLOGY,
    pipeline: GeometryPipeline,
    generation: u32,
}

impl GeometryEntry {
    pub(crate) fn index_count(&self) -> u32 {
        self.index_count
    }

    pub(crate) fn topology(&self) -> D3D_PRIMITIVE_TOPOLOGY {
        self.topology
    }

    pub(crate) fn pipeline(&self) -> GeometryPipeline {
        self.pipeline
    }
}

struct GeometryArenaBuffer {
    resource: ID3D12Resource,
    handle: GpuResourceHandle,
    capacity: u32,
    state: D3D12_RESOURCE_STATES,
}

pub(crate) struct GeometryRegistry {
    entries: Vec<Option<GeometryEntry>>,
    planner: crate::render::geometry_upload::GeometryArenaPlanner,
    vertex: Option<GeometryArenaBuffer>,
    index: Option<GeometryArenaBuffer>,
}

impl GeometryRegistry {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            planner: crate::render::geometry_upload::GeometryArenaPlanner::new(),
            vertex: None,
            index: None,
        }
    }

    pub(crate) fn begin_frame(&mut self) {}

    pub(crate) fn release(&mut self, shared: &super::device::SharedGpu) {
        for buffer in [self.vertex.take(), self.index.take()]
            .into_iter()
            .flatten()
        {
            let _ = shared.release(buffer.handle);
        }
    }

    pub(crate) fn get(&self, id: GeometryId) -> Option<&GeometryEntry> {
        self.entries
            .get(id.index() as usize)
            .and_then(Option::as_ref)
            .filter(|entry| entry.generation == id.generation())
    }

    pub(crate) fn touch(&mut self, _id: GeometryId) {}

    pub(crate) fn vertex_view(&self, entry: &GeometryEntry) -> D3D12_VERTEX_BUFFER_VIEW {
        vertex_view(
            &self.vertex.as_ref().expect("geometry arena").resource,
            entry.vertex_offset,
            entry.vertex_len,
            entry.vertex_stride,
        )
    }

    pub(crate) fn index_view(&self, entry: &GeometryEntry) -> D3D12_INDEX_BUFFER_VIEW {
        index_view(
            &self.index.as_ref().expect("geometry arena").resource,
            entry.index_offset,
            entry.index_len,
            index_format(entry.index_type),
        )
    }

    pub(crate) fn prepare(
        &mut self,
        shared: &super::device::SharedGpu,
        list: &ID3D12GraphicsCommandList,
        staging: &mut super::compositor::GeometryUploadArena,
        geometry_table: &[crate::paint::instance::GeometryDrawGpu],
        slot: usize,
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<usize, EngineError> {
        let result = self.prepare_inner(shared, list, staging, geometry_table, slot, retired);
        if result.is_err() {
            self.planner.reset();
            for buffer in [self.vertex.take(), self.index.take()]
                .into_iter()
                .flatten()
            {
                retired.push(buffer.handle);
            }
        }
        result
    }

    fn prepare_inner(
        &mut self,
        shared: &super::device::SharedGpu,
        list: &ID3D12GraphicsCommandList,
        staging: &mut super::compositor::GeometryUploadArena,
        geometry_table: &[crate::paint::instance::GeometryDrawGpu],
        slot: usize,
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<usize, EngineError> {
        staging.begin(slot);
        let plan = self.planner.plan(geometry_table);
        if plan.vertex_capacity == 0 && plan.index_capacity == 0 {
            return Ok(0);
        }
        if plan.vertex_capacity > self.vertex.as_ref().map_or(0, |buffer| buffer.capacity) {
            Self::grow_arena(
                shared,
                list,
                &mut self.vertex,
                plan.vertex_capacity,
                D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                retired,
            )?;
        }
        if plan.index_capacity > self.index.as_ref().map_or(0, |buffer| buffer.capacity) {
            Self::grow_arena(
                shared,
                list,
                &mut self.index,
                plan.index_capacity,
                D3D12_RESOURCE_STATE_INDEX_BUFFER,
                retired,
            )?;
        }
        let mut uploaded = 0usize;
        if !plan.vertex_uploads.is_empty() {
            Self::upload_pages(
                shared,
                list,
                staging,
                slot,
                &mut self.vertex,
                &plan.vertex_uploads,
                D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                &mut uploaded,
                retired,
            )?;
        }
        if !plan.index_uploads.is_empty() {
            Self::upload_pages(
                shared,
                list,
                staging,
                slot,
                &mut self.index,
                &plan.index_uploads,
                D3D12_RESOURCE_STATE_INDEX_BUFFER,
                &mut uploaded,
                retired,
            )?;
        }
        if let Some(vertex) = &mut self.vertex
            && vertex.state != D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER
        {
            transition_buffer(
                list,
                &vertex.resource,
                vertex.state,
                D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
            );
            vertex.state = D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER;
        }
        if let Some(index) = &mut self.index
            && index.state != D3D12_RESOURCE_STATE_INDEX_BUFFER
        {
            transition_buffer(
                list,
                &index.resource,
                index.state,
                D3D12_RESOURCE_STATE_INDEX_BUFFER,
            );
            index.state = D3D12_RESOURCE_STATE_INDEX_BUFFER;
        }
        for placement in &plan.placements {
            let slot_index = placement.id.index() as usize;
            if self.entries.len() <= slot_index {
                self.entries.resize_with(slot_index + 1, || None);
            }
            self.entries[slot_index] = Some(GeometryEntry {
                vertex_offset: placement.vertex_offset,
                vertex_len: placement.vertex_len,
                vertex_stride: placement.vertex_stride,
                index_offset: placement.index_offset,
                index_len: placement.index_len,
                index_type: placement.index_type,
                index_count: placement.index_count(),
                topology: match placement.topology {
                    Topology::TriangleList => D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
                    Topology::TriangleStrip => D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
                },
                pipeline: placement.pipeline,
                generation: placement.generation,
            });
        }
        Ok(uploaded)
    }

    fn grow_arena(
        shared: &super::device::SharedGpu,
        list: &ID3D12GraphicsCommandList,
        slot: &mut Option<GeometryArenaBuffer>,
        capacity: u32,
        final_state: D3D12_RESOURCE_STATES,
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<(), EngineError> {
        let resource = create_geometry_buffer(shared, capacity)?;
        let handle = shared.allocate(resource.clone());
        let mut buffer = GeometryArenaBuffer {
            resource,
            handle,
            capacity,
            state: D3D12_RESOURCE_STATE_COMMON,
        };
        if let Some(old) = slot.take() {
            transition_buffer(
                list,
                &old.resource,
                old.state,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            transition_buffer(
                list,
                &buffer.resource,
                buffer.state,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            unsafe {
                list.CopyBufferRegion(
                    &buffer.resource,
                    0,
                    &old.resource,
                    0,
                    u64::from(old.capacity),
                );
            }
            retired.push(old.handle);
            buffer.state = D3D12_RESOURCE_STATE_COPY_DEST;
        }
        if buffer.state != final_state {
            transition_buffer(list, &buffer.resource, buffer.state, final_state);
            buffer.state = final_state;
        }
        *slot = Some(buffer);
        Ok(())
    }

    fn upload_pages(
        shared: &super::device::SharedGpu,
        list: &ID3D12GraphicsCommandList,
        staging: &mut super::compositor::GeometryUploadArena,
        slot: usize,
        buffer: &mut Option<GeometryArenaBuffer>,
        pages: &[crate::render::geometry_upload::GeometryPageUpload],
        final_state: D3D12_RESOURCE_STATES,
        uploaded: &mut usize,
        retired: &mut Vec<GpuResourceHandle>,
    ) -> Result<(), EngineError> {
        let Some(buffer) = buffer else {
            return Ok(());
        };
        if buffer.state != D3D12_RESOURCE_STATE_COPY_DEST {
            transition_buffer(
                list,
                &buffer.resource,
                buffer.state,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            buffer.state = D3D12_RESOURCE_STATE_COPY_DEST;
        }
        for page in pages {
            let (staging_resource, staging_offset) =
                staging.stage(shared, slot, &page.bytes, retired)?;
            unsafe {
                list.CopyBufferRegion(
                    &buffer.resource,
                    u64::from(page.offset),
                    staging_resource,
                    u64::from(staging_offset),
                    u64::from(page.bytes.len() as u32),
                );
            }
            *uploaded += page.bytes.len();
        }
        transition_buffer(list, &buffer.resource, buffer.state, final_state);
        buffer.state = final_state;
        Ok(())
    }
}

fn create_geometry_buffer(
    shared: &super::device::SharedGpu,
    capacity: u32,
) -> Result<ID3D12Resource, EngineError> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: u64::from(capacity.max(4)),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
        ..D3D12_RESOURCE_DESC::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
    };
    let mut out: Option<ID3D12Resource> = None;
    unsafe {
        shared.raw().CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut out,
        )
    }
    .map_err(|error| init_error_from("CreateCommittedResource(geometry)", error))?;
    out.ok_or_else(|| EngineError::AppInit {
        detail: smol_str::SmolStr::new_static("d3d12 geometry buffer missing"),
    })
}

fn vertex_view(
    resource: &ID3D12Resource,
    offset: u32,
    len: u32,
    stride: u32,
) -> D3D12_VERTEX_BUFFER_VIEW {
    let location = unsafe { resource.GetGPUVirtualAddress() };
    D3D12_VERTEX_BUFFER_VIEW {
        BufferLocation: location + u64::from(offset),
        SizeInBytes: len,
        StrideInBytes: stride,
    }
}

fn index_view(
    resource: &ID3D12Resource,
    offset: u32,
    len: u32,
    format: DXGI_FORMAT,
) -> D3D12_INDEX_BUFFER_VIEW {
    let location = unsafe { resource.GetGPUVirtualAddress() };
    D3D12_INDEX_BUFFER_VIEW {
        BufferLocation: location + u64::from(offset),
        SizeInBytes: len,
        Format: format,
    }
}

fn index_format(kind: IndexType) -> DXGI_FORMAT {
    match kind {
        IndexType::U16 => DXGI_FORMAT_R16_UINT,
        IndexType::U32 => DXGI_FORMAT_R32_UINT,
    }
}

fn transition_buffer(
    list: &ID3D12GraphicsCommandList,
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    let mut barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: core::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: core::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    unsafe { list.ResourceBarrier(core::slice::from_ref(&barrier)) };
    unsafe {
        let transition: &mut D3D12_RESOURCE_TRANSITION_BARRIER = &mut barrier.Anonymous.Transition;
        core::mem::ManuallyDrop::drop(&mut transition.pResource);
    }
}

#[cfg(test)]
mod tests {

    use super::{
        ATLAS_DESCRIPTORS, ATLAS_GENERATIONS, ATLAS_SRVS, DescriptorArena, LAYER_SRVS, Pipeline,
        SLOT_SRVS, SrvHeap, WINDOW_SRVS,
    };
    use crate::{
        math::px,
        paint::geometry::{GeometryPipeline, IndexType, Topology},
        render::windows::device::Device,
    };

    #[test]
    fn pipeline_builds_on_warp() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let device = Device::new_warp().expect("WARP device");
        let pipeline = Pipeline::new(device.raw()).expect("pipeline");
        let _ = pipeline.root_signature();
        let _ = pipeline.quad();

        let _ = pipeline.quad_run();

        let _ = pipeline.layer();
        let _ = pipeline.geometry(GeometryPipeline::Ui);
    }

    #[test]
    fn the_srv_heap_reserves_the_atlas_segment_before_window_segments() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        let device = Device::new_warp().expect("WARP device");
        let heap = SrvHeap::new(device.raw()).expect("srv heap");
        let mut arena = DescriptorArena::new();
        let first = arena.allocate().expect("first window segment");
        let second = arena.allocate().expect("second window segment");
        assert_eq!(first, ATLAS_DESCRIPTORS, "窗口段从图集双代固定段之后开始");
        assert_eq!(second, ATLAS_DESCRIPTORS + WINDOW_SRVS);
        let descriptor_size = unsafe {
            device.raw().GetDescriptorHandleIncrementSize(
                windows::Win32::Graphics::Direct3D12::D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            )
        };
        let generation0 = heap.atlas_table(0);
        let generation1 = heap.atlas_table(1);
        assert_ne!(generation0.ptr, 0);
        assert_eq!(
            generation1.ptr - generation0.ptr,
            u64::from(descriptor_size) * u64::from(ATLAS_SRVS),
            "两代图集描述符组必须相隔 ATLAS_SRVS 个描述符（换代不覆盖在飞代）"
        );
        assert_ne!(heap.slot_table(first, 0).ptr, generation0.ptr);
        assert_ne!(heap.slot_table(first, 1).ptr, heap.slot_table(first, 0).ptr);
        assert_eq!(ATLAS_GENERATIONS, 2, "C3 的判据建立在恰好两代之上");

        assert_eq!(
            heap.layer_table(first, 0).ptr - heap.slot_table(first, 0).ptr,
            u64::from(descriptor_size) * u64::from(SLOT_SRVS * super::SLOT_COUNT),
            "layer target 描述符段必须紧接在每窗口的帧槽 SRV 之后"
        );
        assert_eq!(
            heap.layer_table(first, 1).ptr - heap.layer_table(first, 0).ptr,
            u64::from(descriptor_size),
            "layer 段按 target 池槽位逐个排布"
        );
        assert_eq!(LAYER_SRVS, 16, "layer 描述符段 = target 池上限");
        assert_eq!(
            WINDOW_SRVS,
            SLOT_SRVS * super::SLOT_COUNT + LAYER_SRVS,
            "窗口段必须包含 layer 段"
        );

        arena.free(first);
        assert_eq!(arena.allocate(), Some(first));
    }

    #[test]
    fn the_descriptor_arena_stops_at_the_heap_capacity() {
        let mut arena = DescriptorArena::new();
        let mut allocated = 0;
        while let Some(base) = arena.allocate() {
            assert!(base + WINDOW_SRVS <= super::SRV_HEAP_CAPACITY);
            allocated += 1;
            assert!(allocated <= super::MAX_WINDOWS);
        }
        assert_eq!(allocated, super::MAX_WINDOWS);
    }

    #[test]
    fn geometry_registry_uploads_pages_incrementally() {
        let _guard = crate::render::windows::device::gpu_test_lock();
        super::super::debug::enable_debug_layer();
        let shared = super::super::device::SharedGpu::new_warp().expect("WARP shared gpu");
        let mut stream = super::super::queue::CommandStream::new(&shared).expect("command stream");
        let mut staging =
            super::super::compositor::GeometryUploadArena::new(&shared).expect("staging arena");
        let mut registry = super::GeometryRegistry::new();
        let mut store = crate::paint::geometry_store::GeometryStore::new();
        let mut vertices = Vec::new();
        for point in [[0.0f32, 0.0f32], [32.0, 0.0], [0.0, 32.0]] {
            vertices.extend_from_slice(&point[0].to_ne_bytes());
            vertices.extend_from_slice(&point[1].to_ne_bytes());
            vertices.extend_from_slice(&(-1.0f32).to_ne_bytes());
        }
        let indices: Vec<u8> = [0u16, 1, 2]
            .iter()
            .flat_map(|index| index.to_ne_bytes())
            .collect();
        let id = store
            .insert(crate::paint::geometry::GeometryDesc {
                vertex_bytes: bytes::Bytes::from(vertices),
                index_bytes: bytes::Bytes::from(indices),
                vertex_stride: GeometryPipeline::Ui.vertex_stride(),
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: crate::math::LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("注册几何");
        let mut retired = Vec::new();
        let draw = |snapshot: std::sync::Arc<crate::paint::geometry::GeometrySnapshot>| {
            crate::paint::instance::GeometryDrawGpu {
                id,
                range: 0..3,
                transform: crate::math::Transform::IDENTITY,
                color: [1.0; 4],
                snapshot,
            }
        };
        let snapshot = store.snapshot_arc(id).expect("快照");
        let full_pages_bytes = snapshot.vertex_len() as usize + snapshot.index_len() as usize;

        let first = {
            let slot = stream.acquire_slot();
            assert!(stream.wait_slot_fence(slot.wait_value).is_ok());
            stream.reset_slot(slot).expect("reset");
            registry.begin_frame();
            let list = stream.list(slot);
            let uploaded = registry
                .prepare(
                    &shared,
                    list,
                    &mut staging,
                    &[draw(std::sync::Arc::clone(&snapshot))],
                    slot.index,
                    &mut retired,
                )
                .expect("prepare");
            stream.submit(slot).expect("submit");
            let _ = stream.wait_slot_fence(slot.signal_value);
            uploaded
        };
        assert_eq!(first, full_pages_bytes, "首帧整份上传");
        let entry = registry.get(id).expect("条目已就绪");
        assert_eq!(entry.index_count(), 3);
        let view = registry.vertex_view(entry);
        assert_eq!(view.StrideInBytes, 12);
        assert_eq!(registry.index_view(entry).SizeInBytes, 6);

        let second = {
            let slot = stream.acquire_slot();
            assert!(stream.wait_slot_fence(slot.wait_value).is_ok());
            stream.reset_slot(slot).expect("reset");
            registry.begin_frame();
            let list = stream.list(slot);
            let uploaded = registry
                .prepare(
                    &shared,
                    list,
                    &mut staging,
                    &[draw(std::sync::Arc::clone(&snapshot))],
                    slot.index,
                    &mut retired,
                )
                .expect("prepare");
            stream.submit(slot).expect("submit");
            let _ = stream.wait_slot_fence(slot.signal_value);
            uploaded
        };
        assert_eq!(second, 0, "同版本帧不得重复上传");

        store
            .update_vertices(id, 0..12, &[7u8; 12])
            .expect("range 更新");
        let updated = store.snapshot_arc(id).expect("新快照");
        let third = {
            let slot = stream.acquire_slot();
            assert!(stream.wait_slot_fence(slot.wait_value).is_ok());
            stream.reset_slot(slot).expect("reset");
            registry.begin_frame();
            let list = stream.list(slot);
            let uploaded = registry
                .prepare(
                    &shared,
                    list,
                    &mut staging,
                    &[draw(updated)],
                    slot.index,
                    &mut retired,
                )
                .expect("prepare");
            stream.submit(slot).expect("submit");
            let _ = stream.wait_slot_fence(slot.signal_value);
            uploaded
        };
        assert!(
            third > 0 && third <= crate::paint::geometry::GEOMETRY_PAGE_BYTES,
            "只上传被触碰的页：{third} B"
        );

        let second_vertices = vec![0x55u8; 36];
        let second_indices = [0u8, 0, 1, 0, 2, 0];
        let second_id = store
            .insert(crate::paint::geometry::GeometryDesc {
                vertex_bytes: bytes::Bytes::from(second_vertices),
                index_bytes: bytes::Bytes::from(second_indices.to_vec()),
                vertex_stride: GeometryPipeline::Ui.vertex_stride(),
                index_type: IndexType::U16,
                topology: Topology::TriangleList,
                bounds: crate::math::LogicalRect::new(px(0.0), px(0.0), px(32.0), px(32.0)),
                pipeline: GeometryPipeline::Ui,
            })
            .expect("second geometry");
        let first_snapshot = store.snapshot_arc(id).expect("first snapshot");
        let second_snapshot = store.snapshot_arc(second_id).expect("second snapshot");
        let growth_uploaded = {
            let slot = stream.acquire_slot();
            assert!(stream.wait_slot_fence(slot.wait_value).is_ok());
            stream.reset_slot(slot).expect("reset");
            registry.begin_frame();
            let list = stream.list(slot);
            let uploaded = registry
                .prepare(
                    &shared,
                    list,
                    &mut staging,
                    &[
                        crate::paint::instance::GeometryDrawGpu {
                            id,
                            range: 0..3,
                            transform: crate::math::Transform::IDENTITY,
                            color: [1.0; 4],
                            snapshot: first_snapshot,
                        },
                        crate::paint::instance::GeometryDrawGpu {
                            id: second_id,
                            range: 0..3,
                            transform: crate::math::Transform::IDENTITY,
                            color: [1.0; 4],
                            snapshot: second_snapshot,
                        },
                    ],
                    slot.index,
                    &mut retired,
                )
                .expect("grow prepare");
            stream.submit(slot).expect("submit");
            let _ = stream.wait_slot_fence(slot.signal_value);
            uploaded
        };
        assert_eq!(growth_uploaded, 42, "只上传第二份几何");
        assert_eq!(
            registry.vertex.as_ref().expect("vertex arena").capacity,
            8192,
            "第二份几何必须扩容同一共享 vertex buffer"
        );
        assert_eq!(registry.index.as_ref().expect("index arena").capacity, 8192);
        let first_entry = registry.get(id).expect("first entry");
        let second_entry = registry.get(second_id).expect("second entry");
        assert_eq!(first_entry.vertex_offset, 0);
        assert_eq!(second_entry.vertex_offset, 4096);
        assert_eq!(
            registry.vertex_view(second_entry).BufferLocation
                - registry.vertex_view(first_entry).BufferLocation,
            4096,
            "两份几何必须在同一 buffer 的不同 offset"
        );

        let vertex_arena = registry.vertex.as_ref().expect("vertex arena");
        let vertex_resource = vertex_arena.resource.clone();
        let vertex_state = vertex_arena.state;
        let readback = {
            use windows::Win32::Graphics::{
                Direct3D12::{
                    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
                    D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                },
                Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC},
            };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: 8192,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..D3D12_RESOURCE_DESC::default()
            };
            let heap = D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_READBACK,
                CPUPageProperty:
                    windows::Win32::Graphics::Direct3D12::D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
                MemoryPoolPreference:
                    windows::Win32::Graphics::Direct3D12::D3D12_MEMORY_POOL_UNKNOWN,
                CreationNodeMask: 1,
                VisibleNodeMask: 1,
            };
            let mut out: Option<windows::Win32::Graphics::Direct3D12::ID3D12Resource> = None;
            unsafe {
                shared
                    .raw()
                    .CreateCommittedResource(
                        &heap,
                        D3D12_HEAP_FLAG_NONE,
                        &desc,
                        D3D12_RESOURCE_STATE_COMMON,
                        None,
                        &mut out,
                    )
                    .expect("readback resource");
            }
            out.expect("readback")
        };
        let readback_handle = shared.allocate(readback.clone());
        {
            let slot = stream.acquire_slot();
            assert!(stream.wait_slot_fence(slot.wait_value).is_ok());
            stream.reset_slot(slot).expect("reset");
            let list = stream.list(slot);
            super::transition_buffer(
                list,
                &vertex_resource,
                vertex_state,
                windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_SOURCE,
            );
            unsafe {
                list.CopyBufferRegion(&readback, 0, &vertex_resource, 0, 8192);
            }
            super::transition_buffer(
                list,
                &vertex_resource,
                windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_COPY_SOURCE,
                windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
            );
            stream.submit(slot).expect("submit readback");
            let _ = stream.wait_slot_fence(slot.signal_value);
        }
        let mut pointer: *mut core::ffi::c_void = std::ptr::null_mut();
        let range = windows::Win32::Graphics::Direct3D12::D3D12_RANGE { Begin: 0, End: 0 };
        unsafe {
            readback
                .Map(0, Some(&range), Some(core::ptr::addr_of_mut!(pointer)))
                .expect("map readback");
            let bytes = std::slice::from_raw_parts(pointer.cast::<u8>(), 36);
            assert_eq!(
                &bytes[0..12],
                &[7u8; 12],
                "升档复制必须保留第一份几何的更新后顶点"
            );
            assert_eq!(
                &bytes[12..24],
                &[0, 0, 0, 66, 0, 0, 0, 0, 0, 0, 128, 191],
                "升档复制必须保留第一份几何的旧顶点"
            );
            assert_eq!(&bytes[24..36], &[0, 0, 0, 0, 0, 0, 0, 66, 0, 0, 128, 191]);
            readback.Unmap(0, None);
        }
        let _ = shared.release(readback_handle);

        let _ = stream.wait_idle();
        let _ = stream.release_completed();
        registry.release(&shared);
        staging.release(&shared);
        for handle in retired {
            let _ = shared.release(handle);
        }
        drop(stream);
    }
}

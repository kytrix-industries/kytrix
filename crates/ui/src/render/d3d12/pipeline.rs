use std::mem::{ManuallyDrop, size_of};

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
                D3D12_FILL_MODE_SOLID, D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                D3D12_INPUT_ELEMENT_DESC, D3D12_INPUT_LAYOUT_DESC, D3D12_LOGIC_OP_NOOP,
                D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RASTERIZER_DESC,
                D3D12_RENDER_TARGET_BLEND_DESC, D3D12_ROOT_CONSTANTS,
                D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_PARAMETER1,
                D3D12_ROOT_PARAMETER1_0, D3D12_ROOT_SIGNATURE_DESC1,
                D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
                D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
                D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS,
                D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS,
                D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS, D3D12_SHADER_BYTECODE,
                D3D12_SHADER_VISIBILITY_ALL, D3D12_SHADER_VISIBILITY_PIXEL,
                D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK, D3D12_STATIC_SAMPLER_DESC,
                D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_VERSIONED_ROOT_SIGNATURE_DESC,
                D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0, D3D12SerializeVersionedRootSignature,
                ID3D12Device, ID3D12PipelineState, ID3D12RootSignature,
            },
            Dxgi::Common::{
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32G32_FLOAT,
                DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
            },
        },
    },
    core::s,
};

use crate::{chart::GpuChartVertex, error::RenderError};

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

pub(crate) const ROOT_CONSTANT_DWORDS: u32 = 12;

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

pub(crate) fn create_all_pipelines(
    device: &ID3D12Device,
    root_sig: &ID3D12RootSignature,
) -> Result<[ID3D12PipelineState; 9], RenderError> {
    create_all_pipelines_with(root_sig, &mut |desc| {
        unsafe { device.CreateGraphicsPipelineState(desc) }.map_err(pipeline_err)
    })
}

pub(crate) fn create_all_pipelines_with(
    root_sig: &ID3D12RootSignature,
    create_pso: &mut dyn FnMut(
        &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    ) -> Result<ID3D12PipelineState, RenderError>,
) -> Result<[ID3D12PipelineState; 9], RenderError> {
    const _: () = assert!(size_of::<GpuChartVertex>() == 32);
    let chart_elems = [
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
    ];
    let specs: [(&[u8], &[u8], bool, bool); 9] = [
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
    let mut created = Vec::with_capacity(specs.len());
    for &(vs, ps, has_vb, premul) in &specs {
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
        let pso = create_pso(&desc);
        unsafe {
            ManuallyDrop::drop(&mut desc.pRootSignature);
        }
        created.push(pso?);
    }
    let mut iter = created.into_iter();
    Ok(std::array::from_fn(|_| iter.next().expect("9 psos")))
}

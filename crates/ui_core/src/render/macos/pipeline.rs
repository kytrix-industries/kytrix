use std::path::PathBuf;

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLColorWriteMask, MTLComputePipelineState, MTLDevice,
    MTLFunction, MTLLibrary, MTLPixelFormat, MTLRenderPipelineDescriptor, MTLRenderPipelineState,
    MTLVertexDescriptor, MTLVertexFormat, MTLVertexStepFunction,
};

use crate::{
    error::EngineError,
    paint::{atlas::AtlasKind, geometry::GeometryPipeline},
    render::{batch::QuadPath, macos::device::init_error},
};

const QUAD_METALLIB: &str = concat!(env!("OUT_DIR"), "/shaders/quad.metallib");
const GEOMETRY_METALLIB: &str = concat!(env!("OUT_DIR"), "/shaders/geometry.metallib");
const LAYER_METALLIB: &str = concat!(env!("OUT_DIR"), "/shaders/layer.metallib");
const MOTION_METALLIB: &str = concat!(env!("OUT_DIR"), "/shaders/motion.metallib");

const SKIPPED: &[u8] = b"KYTRIX-SHADER-SKIPPED";

enum Library {
    Quad,
    Geometry,
    Layer,
}

pub(crate) struct ShaderSet {
    quad: Retained<ProtocolObject<dyn MTLLibrary>>,
    geometry: Retained<ProtocolObject<dyn MTLLibrary>>,
    layer: Retained<ProtocolObject<dyn MTLLibrary>>,
    motion: Retained<ProtocolObject<dyn MTLLibrary>>,
}

impl ShaderSet {
    pub(crate) fn load(device: &ProtocolObject<dyn MTLDevice>) -> Result<Self, EngineError> {
        let quad = load_library(
            device,
            QUAD_METALLIB,
            include_bytes!(concat!(env!("OUT_DIR"), "/shaders/quad.metallib")),
        )?;
        let geometry = load_library(
            device,
            GEOMETRY_METALLIB,
            include_bytes!(concat!(env!("OUT_DIR"), "/shaders/geometry.metallib")),
        )?;
        let layer = load_library(
            device,
            LAYER_METALLIB,
            include_bytes!(concat!(env!("OUT_DIR"), "/shaders/layer.metallib")),
        )?;
        let motion = load_library(
            device,
            MOTION_METALLIB,
            include_bytes!(concat!(env!("OUT_DIR"), "/shaders/motion.metallib")),
        )?;
        Ok(Self {
            quad,
            geometry,
            layer,
            motion,
        })
    }

    fn function(
        library: &ProtocolObject<dyn MTLLibrary>,
        name: &str,
        path: &str,
    ) -> Result<Retained<ProtocolObject<dyn MTLFunction>>, EngineError> {
        library
            .newFunctionWithName(&objc2_foundation::NSString::from_str(name))
            .ok_or(EngineError::ShaderLoad {
                target: "metallib",
                path: PathBuf::from(format!("{path}#{name}")),
            })
    }

    pub(crate) fn motion_kernel(
        &self,
    ) -> Result<Retained<ProtocolObject<dyn MTLFunction>>, EngineError> {
        Self::function(&self.motion, "cs_main", MOTION_METALLIB)
    }
}

fn load_library(
    device: &ProtocolObject<dyn MTLDevice>,
    path: &str,
    bytes: &[u8],
) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, EngineError> {
    if bytes.starts_with(SKIPPED) {
        return Err(EngineError::ShaderLoad {
            target: "metallib",
            path: PathBuf::from(path),
        });
    }
    let data = dispatch2::DispatchData::from_bytes(bytes);
    device
        .newLibraryWithData_error(&data)
        .map_err(|_| EngineError::ShaderLoad {
            target: "metallib",
            path: PathBuf::from(path),
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BlendMode {
    Premultiplied,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PipelineLayout {
    Quad,
    QuadSolid,
    QuadRounded,
    QuadShadow,
    QuadClip,
    QuadClipInterp,
    QuadRun,
    QuadRunInterp,
    Layer,
    GeometryUi,
    GeometryTextured(AtlasKind),
}

impl PipelineLayout {
    pub(crate) fn for_geometry(pipeline: GeometryPipeline) -> Self {
        match pipeline {
            GeometryPipeline::Ui => Self::GeometryUi,
            GeometryPipeline::Textured { atlas } => Self::GeometryTextured(atlas),
        }
    }

    fn vertex_stride(self) -> Option<usize> {
        match self {
            Self::Quad
            | Self::QuadSolid
            | Self::QuadRounded
            | Self::QuadShadow
            | Self::QuadClip
            | Self::QuadClipInterp
            | Self::QuadRun
            | Self::QuadRunInterp
            | Self::Layer => None,
            Self::GeometryUi => Some(12),
            Self::GeometryTextured(_) => Some(16),
        }
    }

    fn second_attribute(self) -> Option<MTLVertexFormat> {
        match self {
            Self::Quad
            | Self::QuadSolid
            | Self::QuadRounded
            | Self::QuadShadow
            | Self::QuadClip
            | Self::QuadClipInterp
            | Self::QuadRun
            | Self::QuadRunInterp
            | Self::Layer => None,
            Self::GeometryUi => Some(MTLVertexFormat::Float),
            Self::GeometryTextured(_) => Some(MTLVertexFormat::Float2),
        }
    }

    fn functions(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Quad => (QUAD_METALLIB, "vs_main", "ps_main"),
            Self::QuadSolid => (QUAD_METALLIB, "vs_quad_solid", "ps_quad_solid"),
            Self::QuadRounded => (QUAD_METALLIB, "vs_quad_rounded", "ps_quad_rounded"),
            Self::QuadShadow => (QUAD_METALLIB, "vs_quad_shadow", "ps_quad_shadow"),
            Self::QuadClip => (QUAD_METALLIB, "vs_main", "ps_quad_clip"),
            Self::QuadClipInterp => (QUAD_METALLIB, "vs_quad_clip_interp", "ps_quad_clip_interp"),
            Self::QuadRun => (QUAD_METALLIB, "vs_run", "ps_run"),
            Self::QuadRunInterp => (QUAD_METALLIB, "vs_run_interp", "ps_run_interp"),
            Self::Layer => (LAYER_METALLIB, "vs_layer", "ps_layer"),
            Self::GeometryUi => (GEOMETRY_METALLIB, "vs_ui", "ps_ui"),
            Self::GeometryTextured(AtlasKind::Image) => {
                (GEOMETRY_METALLIB, "vs_textured", "ps_textured_image")
            }
            Self::GeometryTextured(AtlasKind::Glyph | AtlasKind::ColorGlyph) => {
                (GEOMETRY_METALLIB, "vs_textured", "ps_textured_glyph")
            }
        }
    }

    fn library(self) -> Library {
        match self {
            Self::GeometryUi | Self::GeometryTextured(_) => Library::Geometry,
            Self::Layer => Library::Layer,
            _ => Library::Quad,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PipelineKey {
    format: MTLPixelFormat,
    blend: BlendMode,
    layout: PipelineLayout,
}

pub(crate) struct PipelineSet {
    quad: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    quad_solid: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    quad_rounded: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    quad_shadow: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    quad_clip: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    quad_clip_interp: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    quad_run: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    quad_run_interp: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    layer: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    geometry_ui: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    geometry_image: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    geometry_glyph: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
}

impl PipelineSet {
    pub(crate) const KEYS: usize = 12;

    pub(crate) fn keys(format: MTLPixelFormat, blend: BlendMode) -> [PipelineKey; Self::KEYS] {
        [
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::Quad,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::QuadSolid,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::QuadRounded,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::QuadShadow,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::QuadClip,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::QuadClipInterp,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::QuadRun,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::QuadRunInterp,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::Layer,
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::for_geometry(GeometryPipeline::Ui),
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::for_geometry(GeometryPipeline::Textured {
                    atlas: AtlasKind::Image,
                }),
            },
            PipelineKey {
                format,
                blend,
                layout: PipelineLayout::for_geometry(GeometryPipeline::Textured {
                    atlas: AtlasKind::Glyph,
                }),
            },
        ]
    }

    pub(crate) fn from_resolved(
        resolved: [Retained<ProtocolObject<dyn MTLRenderPipelineState>>; Self::KEYS],
    ) -> Self {
        let [
            quad,
            quad_solid,
            quad_rounded,
            quad_shadow,
            quad_clip,
            quad_clip_interp,
            quad_run,
            quad_run_interp,
            layer,
            geometry_ui,
            geometry_image,
            geometry_glyph,
        ] = resolved;
        Self {
            quad,
            quad_solid,
            quad_rounded,
            quad_shadow,
            quad_clip,
            quad_clip_interp,
            quad_run,
            quad_run_interp,
            layer,
            geometry_ui,
            geometry_image,
            geometry_glyph,
        }
    }

    pub(crate) fn quad(&self) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        &self.quad
    }

    pub(crate) fn quad_path(&self, path: QuadPath) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        match path {
            QuadPath::Solid => &self.quad_solid,
            QuadPath::Rounded => &self.quad_rounded,
            QuadPath::Shadow => &self.quad_shadow,
            QuadPath::ClipInterp => &self.quad_clip_interp,
            QuadPath::QuadClip => &self.quad_clip,
            QuadPath::Uber => &self.quad,
        }
    }

    pub(crate) fn layer(&self) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        &self.layer
    }

    pub(crate) fn quad_run(&self) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        &self.quad_run
    }

    pub(crate) fn quad_run_interp(&self) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        &self.quad_run_interp
    }

    pub(crate) fn geometry(
        &self,
        pipeline: GeometryPipeline,
    ) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        match pipeline {
            GeometryPipeline::Ui => &self.geometry_ui,
            GeometryPipeline::Textured {
                atlas: AtlasKind::Image,
            } => &self.geometry_image,
            GeometryPipeline::Textured {
                atlas: AtlasKind::Glyph | AtlasKind::ColorGlyph,
            } => &self.geometry_glyph,
        }
    }

    #[cfg(test)]
    pub(crate) fn distinct_states(&self) -> bool {
        let pointers = [
            Retained::as_ptr(&self.quad),
            Retained::as_ptr(&self.quad_solid),
            Retained::as_ptr(&self.quad_rounded),
            Retained::as_ptr(&self.quad_shadow),
            Retained::as_ptr(&self.quad_clip),
            Retained::as_ptr(&self.quad_clip_interp),
            Retained::as_ptr(&self.quad_run),
            Retained::as_ptr(&self.quad_run_interp),
            Retained::as_ptr(&self.layer),
            Retained::as_ptr(&self.geometry_ui),
            Retained::as_ptr(&self.geometry_image),
            Retained::as_ptr(&self.geometry_glyph),
        ];
        pointers
            .iter()
            .enumerate()
            .all(|(index, pointer)| !pointers[index + 1..].contains(pointer))
    }
}

pub(crate) fn build_pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    shaders: &ShaderSet,
    key: PipelineKey,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, EngineError> {
    let (path, vertex_entry, fragment_entry) = key.layout.functions();
    let library = match key.layout.library() {
        Library::Quad => &shaders.quad,
        Library::Geometry => &shaders.geometry,
        Library::Layer => &shaders.layer,
    };
    let vs = ShaderSet::function(library, vertex_entry, path)?;
    let fs = ShaderSet::function(library, fragment_entry, path)?;
    let descriptor = MTLRenderPipelineDescriptor::new();
    descriptor.setVertexFunction(Some(&vs));
    descriptor.setFragmentFunction(Some(&fs));
    if let (Some(stride), Some(second_format)) =
        (key.layout.vertex_stride(), key.layout.second_attribute())
    {
        let layout = MTLVertexDescriptor::new();
        unsafe {
            let buffer = layout.layouts().objectAtIndexedSubscript(0);
            buffer.setStride(stride);
            buffer.setStepFunction(MTLVertexStepFunction::PerVertex);
            let position = layout.attributes().objectAtIndexedSubscript(0);
            position.setFormat(MTLVertexFormat::Float2);
            position.setOffset(0);
            position.setBufferIndex(0);
            let second = layout.attributes().objectAtIndexedSubscript(1);
            second.setFormat(second_format);
            second.setOffset(8);
            second.setBufferIndex(0);
        }
        descriptor.setVertexDescriptor(Some(&layout));
    }
    let attachment = unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) };
    attachment.setPixelFormat(key.format);
    match key.blend {
        BlendMode::Premultiplied => {
            attachment.setBlendingEnabled(true);
            attachment.setSourceRGBBlendFactor(MTLBlendFactor::One);
            attachment.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            attachment.setRgbBlendOperation(MTLBlendOperation::Add);
            attachment.setSourceAlphaBlendFactor(MTLBlendFactor::One);
            attachment.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            attachment.setAlphaBlendOperation(MTLBlendOperation::Add);
        }
    }
    attachment.setWriteMask(MTLColorWriteMask::All);
    device
        .newRenderPipelineStateWithDescriptor_error(&descriptor)
        .map_err(|error| {
            init_error(
                "newRenderPipelineState",
                error.localizedDescription().to_string(),
            )
        })
}

pub(crate) fn build_motion_pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    shaders: &ShaderSet,
) -> Result<Retained<ProtocolObject<dyn MTLComputePipelineState>>, EngineError> {
    let kernel = shaders.motion_kernel()?;
    device
        .newComputePipelineStateWithFunction_error(&kernel)
        .map_err(|error| {
            init_error(
                "newComputePipelineState(motion)",
                error.localizedDescription().to_string(),
            )
        })
}

#[cfg(test)]
mod tests {
    use objc2_metal::{MTLPixelFormat, MTLVertexFormat};

    use super::{BlendMode, PipelineKey, PipelineLayout, PipelineSet};
    use crate::paint::{atlas::AtlasKind, geometry::GeometryPipeline};

    fn key(layout: PipelineLayout) -> PipelineKey {
        PipelineKey {
            format: MTLPixelFormat::BGRA8Unorm_sRGB,
            blend: BlendMode::Premultiplied,
            layout,
        }
    }

    #[test]
    fn the_cache_key_separates_every_pso_input() {
        assert_eq!(key(PipelineLayout::Quad), key(PipelineLayout::Quad));
        assert_ne!(key(PipelineLayout::Quad), key(PipelineLayout::QuadRun));
        assert_ne!(key(PipelineLayout::Quad), key(PipelineLayout::GeometryUi));
        assert_ne!(
            key(PipelineLayout::GeometryUi),
            key(PipelineLayout::GeometryTextured(AtlasKind::Glyph))
        );
        assert_ne!(
            key(PipelineLayout::GeometryTextured(AtlasKind::Image)),
            key(PipelineLayout::GeometryTextured(AtlasKind::Glyph))
        );
        let mut other = key(PipelineLayout::Quad);
        other.format = MTLPixelFormat::BGRA8Unorm;
        assert_ne!(other, key(PipelineLayout::Quad));
    }

    #[test]
    fn the_pipeline_set_keys_match_the_geometry_selector() {
        let keys = PipelineSet::keys(MTLPixelFormat::BGRA8Unorm_sRGB, BlendMode::Premultiplied);
        assert_eq!(keys.len(), 12);
        assert_eq!(keys[0].layout, PipelineLayout::Quad);
        assert_eq!(keys[1].layout, PipelineLayout::QuadSolid);
        assert_eq!(keys[2].layout, PipelineLayout::QuadRounded);
        assert_eq!(keys[3].layout, PipelineLayout::QuadShadow);
        assert_eq!(keys[4].layout, PipelineLayout::QuadClip);
        assert_eq!(keys[5].layout, PipelineLayout::QuadClipInterp);
        assert_eq!(keys[6].layout, PipelineLayout::QuadRun);
        assert_eq!(keys[7].layout, PipelineLayout::QuadRunInterp);
        assert_eq!(keys[8].layout, PipelineLayout::Layer);
        assert_eq!(
            keys[9].layout,
            PipelineLayout::for_geometry(GeometryPipeline::Ui)
        );
        assert_eq!(
            keys[10].layout,
            PipelineLayout::for_geometry(GeometryPipeline::Textured {
                atlas: AtlasKind::Image,
            })
        );
        assert_eq!(
            keys[11].layout,
            PipelineLayout::for_geometry(GeometryPipeline::Textured {
                atlas: AtlasKind::Glyph,
            })
        );
        for (index, left) in keys.iter().enumerate() {
            assert!(!keys[index + 1..].contains(left), "键 {left:?} 与后面重复");
        }
        for layout in [
            PipelineLayout::Quad,
            PipelineLayout::QuadSolid,
            PipelineLayout::QuadRounded,
            PipelineLayout::QuadShadow,
            PipelineLayout::QuadClip,
            PipelineLayout::QuadClipInterp,
            PipelineLayout::QuadRun,
            PipelineLayout::QuadRunInterp,
            PipelineLayout::Layer,
        ] {
            assert_eq!(layout.vertex_stride(), None, "{layout:?} 不用顶点缓冲");
            assert_eq!(layout.second_attribute(), None, "{layout:?} 无第二属性");
            let (library, vertex, fragment) = layout.functions();
            if layout == PipelineLayout::Layer {
                assert_eq!(library, super::LAYER_METALLIB);
                assert_eq!(vertex, "vs_layer");
                assert_eq!(fragment, "ps_layer");
                continue;
            }
            assert_eq!(library, super::QUAD_METALLIB);
            assert!(
                fragment.starts_with("ps_"),
                "{layout:?} 片元入口 {fragment}"
            );
            assert!(vertex.starts_with("vs_"), "{layout:?} 顶点入口 {vertex}");
        }
        assert_eq!(PipelineLayout::GeometryUi.vertex_stride(), Some(12));
        assert_eq!(
            PipelineLayout::GeometryTextured(AtlasKind::Image).vertex_stride(),
            Some(16)
        );
        assert_eq!(
            PipelineLayout::GeometryUi.second_attribute(),
            Some(MTLVertexFormat::Float),
            "12 B 布局的第二个属性是标量覆盖率距离"
        );
        assert_eq!(
            PipelineLayout::GeometryTextured(AtlasKind::Glyph).second_attribute(),
            Some(MTLVertexFormat::Float2),
            "16 B 布局的第二个属性是 uv"
        );
        assert_eq!(PipelineLayout::Quad.second_attribute(), None);
        assert_eq!(PipelineLayout::QuadRun.second_attribute(), None);
    }
}

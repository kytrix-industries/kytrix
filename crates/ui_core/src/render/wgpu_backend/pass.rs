use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};

use crate::{
    animation::{GpuMotionSlot, MotionTable},
    chart::GpuChartVertex,
    render::wgpu_backend::atlas_gpu::GpuAtlasPool,
    resources::ResourceId,
    scene::{
        BatchPlan, DisplayList, EffectQuad, GlyphQuad, GlyphRunMeta, GpuClipEntry, RenderBatch,
        SolidQuad,
    },
};

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct FrameUniforms {
    pub viewport: [f32; 2],
    pub inv_viewport: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct ChartDrawUniform {
    clip_id: u32,
    motion_id: u32,
    pad0: u32,
    pad1: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct LayerCompositeUniform {
    rect: [f32; 4],
    uv: [f32; 4],
    opacity: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct ImageUniform {
    rect: [f32; 4],
    radii: [f32; 4],
    uv: [f32; 4],
    tint: [f32; 4],
    clip_id: u32,
    motion_id: u32,
    pad0: u32,
    pad1: u32,
}

struct CachedGpuImage {
    width: u32,
    height: u32,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct BackdropUniform {
    rect: [f32; 4],
    radii: [f32; 4],
    texel_offset: [f32; 2],
    clip_id: u32,
    motion_id: u32,
}

struct BackdropTextures {
    width: u32,
    height: u32,
    snap_tex: wgpu::Texture,
    snap_view: wgpu::TextureView,
    half_view: wgpu::TextureView,
    quarter_view: wgpu::TextureView,
    up_view: wgpu::TextureView,
}

impl BackdropTextures {
    fn new(device: &wgpu::Device, width: u32, height: u32, format: wgpu::TextureFormat) -> Self {
        let w = width.max(1);
        let h = height.max(1);
        let hw = (w / 2).max(1);
        let hh = (h / 2).max(1);
        let qw = (w / 4).max(1);
        let qh = (h / 4).max(1);
        let mk = |label: &str, tw: u32, th: u32, extra: wgpu::TextureUsages| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: tw,
                    height: th,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | extra,
                texture_binding_view_dimension: None,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };
        let (snap_tex, snap_view) = mk("ui_core_bd_snap", w, h, wgpu::TextureUsages::COPY_DST);
        let (_half_tex, half_view) = mk("ui_core_bd_half", hw, hh, wgpu::TextureUsages::empty());
        let (_quarter_tex, quarter_view) =
            mk("ui_core_bd_quarter", qw, qh, wgpu::TextureUsages::empty());
        let (_up_tex, up_view) = mk("ui_core_bd_up", hw, hh, wgpu::TextureUsages::empty());
        Self {
            width: w,
            height: h,
            snap_tex,
            snap_view,
            half_view,
            quarter_view,
            up_view,
        }
    }
}

struct OffscreenLayerSlot {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct OffscreenLayerPool {
    width: u32,
    height: u32,
    slots: Vec<OffscreenLayerSlot>,
}

impl OffscreenLayerPool {
    fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            slots: Vec::new(),
        }
    }

    fn ensure(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: wgpu::TextureFormat,
        depth: usize,
    ) {
        let w = width.max(1);
        let h = height.max(1);
        if self.width != w || self.height != h {
            self.slots.clear();
            self.width = w;
            self.height = h;
        }
        while self.slots.len() < depth {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ui_core_offscreen_layer"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                texture_binding_view_dimension: None,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.slots.push(OffscreenLayerSlot { texture, view });
        }
    }
}

struct DynamicStorageBuffer {
    buffer: wgpu::Buffer,
    capacity_bytes: u64,
}

impl DynamicStorageBuffer {
    fn new(device: &wgpu::Device, label: &str, min_bytes: u64, usage: wgpu::BufferUsages) -> Self {
        let cap = min_bytes.max(64).next_power_of_two();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: cap,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity_bytes: cap,
        }
    }

    fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        usage: wgpu::BufferUsages,
        bytes: &[u8],
    ) {
        if bytes.is_empty() {
            return;
        }
        let needed = bytes.len() as u64;
        if needed > self.capacity_bytes {
            let cap = needed.next_power_of_two();
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: cap,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.capacity_bytes = cap;
        }
        queue.write_buffer(&self.buffer, 0, bytes);
    }
}

pub struct RenderPipelines {
    pub format: wgpu::TextureFormat,
    frame_bgl: wgpu::BindGroupLayout,
    quad_bgl: wgpu::BindGroupLayout,
    glyph_bgl: wgpu::BindGroupLayout,
    chart_bgl: wgpu::BindGroupLayout,
    layer_bgl: wgpu::BindGroupLayout,
    solid_pipeline: wgpu::RenderPipeline,
    effect_pipeline: wgpu::RenderPipeline,
    glyph_mask_pipeline: wgpu::RenderPipeline,
    glyph_color_pipeline: wgpu::RenderPipeline,
    chart_pipeline: wgpu::RenderPipeline,
    layer_pipeline: wgpu::RenderPipeline,
    image_pipeline: wgpu::RenderPipeline,
    kawase_down_pipeline: wgpu::RenderPipeline,
    kawase_up_pipeline: wgpu::RenderPipeline,
    backdrop_comp_pipeline: wgpu::RenderPipeline,
    layer_sampler: wgpu::Sampler,
    frame_uniform: wgpu::Buffer,
    clips_buf: DynamicStorageBuffer,
    motions_buf: DynamicStorageBuffer,
    solids_buf: DynamicStorageBuffer,
    effects_buf: DynamicStorageBuffer,
    glyphs_buf: DynamicStorageBuffer,
    runs_buf: DynamicStorageBuffer,
    backdrop_textures: Option<BackdropTextures>,
    layer_pool: OffscreenLayerPool,
    image_cache: AHashMap<ResourceId, CachedGpuImage>,
}

impl RenderPipelines {
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        atlas_bgl: &wgpu::BindGroupLayout,
    ) -> Self {
        let frame_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui_core_frame_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let quad_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui_core_quad_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let glyph_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui_core_glyph_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let chart_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui_core_chart_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let layer_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui_core_layer_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let quad_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui_core_quad_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/quad.wgsl").into()),
        });
        let glyph_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui_core_glyph_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/glyph.wgsl").into()),
        });
        let chart_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui_core_chart_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/chart.wgsl").into()),
        });
        let layer_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui_core_layer_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/layer.wgsl").into()),
        });
        let backdrop_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui_core_backdrop_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/backdrop.wgsl").into()),
        });
        let image_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui_core_image_wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../shaders/image.wgsl").into()),
        });

        let blend = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let color_target = [Some(wgpu::ColorTargetState {
            format,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
        })];

        let quad_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui_core_quad_pl"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&quad_bgl)],
            immediate_size: 0,
        });
        let solid_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_solid_pipeline"),
            layout: Some(&quad_pl),
            vertex: wgpu::VertexState {
                module: &quad_shader,
                entry_point: Some("vs_solid"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &quad_shader,
                entry_point: Some("fs_solid"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &color_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let effect_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_effect_pipeline"),
            layout: Some(&quad_pl),
            vertex: wgpu::VertexState {
                module: &quad_shader,
                entry_point: Some("vs_effect"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &quad_shader,
                entry_point: Some("fs_effect"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &color_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let glyph_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui_core_glyph_pl"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&glyph_bgl), Some(atlas_bgl)],
            immediate_size: 0,
        });
        let glyph_mask_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_glyph_mask_pipeline"),
            layout: Some(&glyph_pl),
            vertex: wgpu::VertexState {
                module: &glyph_shader,
                entry_point: Some("vs_glyph"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &glyph_shader,
                entry_point: Some("fs_glyph_mask"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &color_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let glyph_color_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_glyph_color_pipeline"),
            layout: Some(&glyph_pl),
            vertex: wgpu::VertexState {
                module: &glyph_shader,
                entry_point: Some("vs_glyph"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &glyph_shader,
                entry_point: Some("fs_glyph_color"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &color_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let chart_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui_core_chart_pl"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&chart_bgl)],
            immediate_size: 0,
        });
        let chart_vbl = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GpuChartVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x2,
                },
                wgpu::VertexAttribute {
                    offset: 8,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 24,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32,
                },
                wgpu::VertexAttribute {
                    offset: 28,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32,
                },
            ],
        };
        let chart_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_chart_pipeline"),
            layout: Some(&chart_pl),
            vertex: wgpu::VertexState {
                module: &chart_shader,
                entry_point: Some("vs_chart"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[Some(chart_vbl)],
            },
            fragment: Some(wgpu::FragmentState {
                module: &chart_shader,
                entry_point: Some("fs_chart"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &color_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let layer_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui_core_layer_pl"),
            bind_group_layouts: &[Some(&frame_bgl), Some(&layer_bgl)],
            immediate_size: 0,
        });
        let layer_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_layer_pipeline"),
            layout: Some(&layer_pl),
            vertex: wgpu::VertexState {
                module: &layer_shader,
                entry_point: Some("vs_layer"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &layer_shader,
                entry_point: Some("fs_layer"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &color_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let image_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_image_pipeline"),
            layout: Some(&layer_pl),
            vertex: wgpu::VertexState {
                module: &image_shader,
                entry_point: Some("vs_image"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &image_shader,
                entry_point: Some("fs_image"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &color_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let replace_target = [Some(wgpu::ColorTargetState {
            format,
            blend: Some(wgpu::BlendState::REPLACE),
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let kawase_down_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_kawase_down_pipeline"),
            layout: Some(&layer_pl),
            vertex: wgpu::VertexState {
                module: &backdrop_shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &backdrop_shader,
                entry_point: Some("fs_kawase_down"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &replace_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let kawase_up_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_core_kawase_up_pipeline"),
            layout: Some(&layer_pl),
            vertex: wgpu::VertexState {
                module: &backdrop_shader,
                entry_point: Some("vs_fullscreen"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &backdrop_shader,
                entry_point: Some("fs_kawase_up"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &replace_target,
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let backdrop_comp_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("ui_core_backdrop_comp_pipeline"),
                layout: Some(&layer_pl),
                vertex: wgpu::VertexState {
                    module: &backdrop_shader,
                    entry_point: Some("vs_backdrop_composite"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &backdrop_shader,
                    entry_point: Some("fs_backdrop_composite"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &color_target,
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let layer_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ui_core_layer_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let frame_uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui_core_frame_uniform"),
            size: std::mem::size_of::<FrameUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let s_usage = wgpu::BufferUsages::STORAGE;
        Self {
            format,
            frame_bgl,
            quad_bgl,
            glyph_bgl,
            chart_bgl,
            layer_bgl,
            solid_pipeline,
            effect_pipeline,
            glyph_mask_pipeline,
            glyph_color_pipeline,
            chart_pipeline,
            layer_pipeline,
            image_pipeline,
            kawase_down_pipeline,
            kawase_up_pipeline,
            backdrop_comp_pipeline,
            layer_sampler,
            frame_uniform,
            clips_buf: DynamicStorageBuffer::new(
                device,
                "ui_core_clips",
                std::mem::size_of::<GpuClipEntry>() as u64 * 64,
                s_usage,
            ),
            motions_buf: DynamicStorageBuffer::new(
                device,
                "ui_core_motions",
                std::mem::size_of::<GpuMotionSlot>() as u64 * 32,
                s_usage,
            ),
            solids_buf: DynamicStorageBuffer::new(
                device,
                "ui_core_solids",
                std::mem::size_of::<SolidQuad>() as u64 * 256,
                s_usage,
            ),
            effects_buf: DynamicStorageBuffer::new(
                device,
                "ui_core_effects",
                std::mem::size_of::<EffectQuad>() as u64 * 64,
                s_usage,
            ),
            glyphs_buf: DynamicStorageBuffer::new(
                device,
                "ui_core_glyphs",
                std::mem::size_of::<GlyphQuad>() as u64 * 1024,
                s_usage,
            ),
            runs_buf: DynamicStorageBuffer::new(
                device,
                "ui_core_runs",
                std::mem::size_of::<GlyphRunMeta>() as u64 * 128,
                s_usage,
            ),
            backdrop_textures: None,
            layer_pool: OffscreenLayerPool::new(),
            image_cache: AHashMap::new(),
        }
    }

    pub fn update_motions_only(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        motion: &MotionTable,
    ) {
        let slots = motion.slots();
        let bytes = unsafe {
            std::slice::from_raw_parts(slots.as_ptr() as *const u8, std::mem::size_of_val(slots))
        };
        self.motions_buf.write(
            device,
            queue,
            "ui_core_motions",
            wgpu::BufferUsages::STORAGE,
            bytes,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target_texture: &wgpu::Texture,
        target_view: &wgpu::TextureView,
        dl: &DisplayList,
        plan: &BatchPlan,
        motion: &MotionTable,
        atlas_pool: &GpuAtlasPool,
    ) -> usize {
        let vp_w = dl.viewport_px[0].max(1) as f32;
        let vp_h = dl.viewport_px[1].max(1) as f32;
        let frame_u = FrameUniforms {
            viewport: [vp_w, vp_h],
            inv_viewport: [1.0 / vp_w, 1.0 / vp_h],
        };
        queue.write_buffer(&self.frame_uniform, 0, bytemuck::bytes_of(&frame_u));

        let fallback_clip = [GpuClipEntry::default()];
        let clips = if dl.clips.is_empty() {
            &fallback_clip[..]
        } else {
            &dl.clips
        };
        self.clips_buf.write(
            device,
            queue,
            "ui_core_clips",
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(clips),
        );
        self.update_motions_only(device, queue, motion);

        let fallback_solid = [SolidQuad::default()];
        let solids = if plan.solid_quads.is_empty() {
            &fallback_solid[..]
        } else {
            &plan.solid_quads
        };
        self.solids_buf.write(
            device,
            queue,
            "ui_core_solids",
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(solids),
        );

        let fallback_effect = [EffectQuad::default()];
        let effects = if plan.effect_quads.is_empty() {
            &fallback_effect[..]
        } else {
            &plan.effect_quads
        };
        self.effects_buf.write(
            device,
            queue,
            "ui_core_effects",
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(effects),
        );

        let fallback_glyph = [GlyphQuad::default()];
        let glyphs = if plan.glyph_quads.is_empty() {
            &fallback_glyph[..]
        } else {
            &plan.glyph_quads
        };
        self.glyphs_buf.write(
            device,
            queue,
            "ui_core_glyphs",
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(glyphs),
        );

        let fallback_run = [GlyphRunMeta::default()];
        let runs = if dl.glyph_runs.is_empty() {
            &fallback_run[..]
        } else {
            &dl.glyph_runs
        };
        self.runs_buf.write(
            device,
            queue,
            "ui_core_runs",
            wgpu::BufferUsages::STORAGE,
            bytemuck::cast_slice(runs),
        );

        let frame_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui_core_frame_bg"),
            layout: &self.frame_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame_uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.clips_buf.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.motions_buf.buffer.as_entire_binding(),
                },
            ],
        });
        let quad_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui_core_quad_bg"),
            layout: &self.quad_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.solids_buf.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.effects_buf.buffer.as_entire_binding(),
                },
            ],
        });
        let glyph_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui_core_glyph_bg"),
            layout: &self.glyph_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.glyphs_buf.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.runs_buf.buffer.as_entire_binding(),
                },
            ],
        });

        let mut chart_resources = Vec::with_capacity(dl.charts.len());
        let mut chart_tris = 0usize;
        for ch in &dl.charts {
            chart_tris += ch.indices.len() / 3;
            let vbytes = unsafe {
                std::slice::from_raw_parts(
                    ch.vertices.as_ptr() as *const u8,
                    std::mem::size_of_val(ch.vertices.as_slice()),
                )
            };
            let vbuf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui_core_chart_vb"),
                size: (vbytes.len() as u64).max(32),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&vbuf, 0, vbytes);
            let ibytes = bytemuck::cast_slice(&ch.indices);
            let ibuf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui_core_chart_ib"),
                size: (ibytes.len() as u64).max(4),
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&ibuf, 0, ibytes);
            let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui_core_chart_ub"),
                size: std::mem::size_of::<ChartDrawUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let cu = ChartDrawUniform {
                clip_id: ch.clip_id,
                motion_id: ch.motion_id,
                pad0: 0,
                pad1: 0,
            };
            queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&cu));
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ui_core_chart_bg"),
                layout: &self.chart_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ubuf.as_entire_binding(),
                }],
            });
            chart_resources.push((vbuf, ibuf, bg, ch.indices.len() as u32));
        }

        if self.image_cache.len() > 512 {
            self.image_cache.clear();
        }
        let mut image_resources: Vec<Option<wgpu::BindGroup>> = Vec::with_capacity(dl.images.len());
        for img in &dl.images {
            if img.image.width == 0 || img.image.height == 0 {
                image_resources.push(None);
                continue;
            }
            let needs_upload = self
                .image_cache
                .get(&img.resource_id)
                .is_none_or(|c| c.width != img.image.width || c.height != img.image.height);
            if needs_upload {
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("ui_core_img_tex"),
                    size: wgpu::Extent3d {
                        width: img.image.width,
                        height: img.image.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    texture_binding_view_dimension: None,
                    view_formats: &[],
                });
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    img.image.pixels.as_ref(),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(img.image.width * 4),
                        rows_per_image: Some(img.image.height),
                    },
                    wgpu::Extent3d {
                        width: img.image.width,
                        height: img.image.height,
                        depth_or_array_layers: 1,
                    },
                );
                let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                self.image_cache.insert(
                    img.resource_id,
                    CachedGpuImage {
                        width: img.image.width,
                        height: img.image.height,
                        _texture: tex,
                        view,
                    },
                );
            }
            let cached = &self.image_cache[&img.resource_id];
            let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("ui_core_img_ub"),
                size: std::mem::size_of::<ImageUniform>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let iu = ImageUniform {
                rect: img.rect,
                radii: img.radii,
                uv: img.uv,
                tint: img.tint,
                clip_id: img.clip_id,
                motion_id: img.motion_id,
                pad0: 0,
                pad1: 0,
            };
            queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&iu));
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ui_core_img_bg"),
                layout: &self.layer_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: ubuf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&cached.view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&self.layer_sampler),
                    },
                ],
            });
            image_resources.push(Some(bg));
        }

        let clear_premul = dl.clear_color.to_premul_linear().0;
        let has_layers = plan
            .batches
            .iter()
            .any(|b| matches!(b, RenderBatch::PushLayer { .. }));
        let has_backdrop = !dl.backdrop_blurs.is_empty();

        if !has_layers && !has_backdrop {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui_core_main_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear_premul[0] as f64,
                            g: clear_premul[1] as f64,
                            b: clear_premul[2] as f64,
                            a: clear_premul[3] as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            for batch in &plan.batches {
                self.record_batch(
                    &mut pass,
                    *batch,
                    &frame_bg,
                    &quad_bg,
                    &glyph_bg,
                    atlas_pool,
                    &chart_resources,
                    &image_resources,
                );
            }
            return chart_tris;
        }

        if has_backdrop {
            let need_recreate = self.backdrop_textures.as_ref().is_none_or(|t| {
                t.width != dl.viewport_px[0].max(1) || t.height != dl.viewport_px[1].max(1)
            });
            if need_recreate {
                self.backdrop_textures = Some(BackdropTextures::new(
                    device,
                    dl.viewport_px[0].max(1),
                    dl.viewport_px[1].max(1),
                    self.format,
                ));
            }
        }

        if has_layers {
            let mut depth = 0usize;
            let mut max_depth = 0usize;
            for batch in &plan.batches {
                match batch {
                    RenderBatch::PushLayer { .. } => {
                        depth += 1;
                        max_depth = max_depth.max(depth);
                    }
                    RenderBatch::PopLayer => {
                        depth = depth.saturating_sub(1);
                    }
                    _ => {}
                }
            }
            self.layer_pool.ensure(
                device,
                dl.viewport_px[0].max(1),
                dl.viewport_px[1].max(1),
                self.format,
                max_depth,
            );
        }

        let mut layer_stack: Vec<(usize, f32)> = Vec::new();
        let mut root_cleared = false;
        let mut cursor = 0usize;
        while cursor < plan.batches.len() {
            match plan.batches[cursor] {
                RenderBatch::PushLayer {
                    opacity, motion_id, ..
                } => {
                    let slot_idx = layer_stack.len();
                    let live_opacity = if motion_id != 0 {
                        (opacity * motion.get(motion_id).opacity()).clamp(0.0, 1.0)
                    } else {
                        opacity
                    };
                    let view = &self.layer_pool.slots[slot_idx].view;
                    {
                        let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("ui_core_layer_clear"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                    }
                    layer_stack.push((slot_idx, live_opacity));
                    cursor += 1;
                }
                RenderBatch::PopLayer => {
                    if let Some((slot_idx, opacity)) = layer_stack.pop() {
                        let view = &self.layer_pool.slots[slot_idx].view;
                        let parent_view = layer_stack
                            .last()
                            .map_or(target_view, |&(idx, _)| &self.layer_pool.slots[idx].view);
                        let load = if layer_stack.is_empty() && !root_cleared {
                            root_cleared = true;
                            wgpu::LoadOp::Clear(wgpu::Color {
                                r: clear_premul[0] as f64,
                                g: clear_premul[1] as f64,
                                b: clear_premul[2] as f64,
                                a: clear_premul[3] as f64,
                            })
                        } else {
                            wgpu::LoadOp::Load
                        };
                        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("ui_core_layer_u"),
                            size: std::mem::size_of::<LayerCompositeUniform>() as u64,
                            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        });
                        let lu = LayerCompositeUniform {
                            rect: [0.0, 0.0, vp_w, vp_h],
                            uv: [0.0, 0.0, 1.0, 1.0],
                            opacity,
                            pad0: 0.0,
                            pad1: 0.0,
                            pad2: 0.0,
                        };
                        queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&lu));
                        let lbg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("ui_core_layer_bg"),
                            layout: &self.layer_bgl,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: ubuf.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::Sampler(&self.layer_sampler),
                                },
                            ],
                        });
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("ui_core_layer_composite"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: parent_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&self.layer_pipeline);
                        pass.set_bind_group(0, &frame_bg, &[]);
                        pass.set_bind_group(1, &lbg, &[]);
                        pass.draw(0..6, 0..1);
                    }
                    cursor += 1;
                }
                RenderBatch::BackdropBlur(idx) => {
                    if layer_stack.is_empty() && !root_cleared {
                        root_cleared = true;
                        let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("ui_core_bd_pre_clear"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: target_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Clear(wgpu::Color {
                                        r: clear_premul[0] as f64,
                                        g: clear_premul[1] as f64,
                                        b: clear_premul[2] as f64,
                                        a: clear_premul[3] as f64,
                                    }),
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                    }
                    if let (Some(bd_item), Some(bd_tex)) = (
                        dl.backdrop_blurs.get(idx as usize),
                        self.backdrop_textures.as_ref(),
                    ) {
                        let active_tex = layer_stack.last().map_or(target_texture, |&(idx, _)| {
                            &self.layer_pool.slots[idx].texture
                        });
                        let active_view = layer_stack
                            .last()
                            .map_or(target_view, |&(idx, _)| &self.layer_pool.slots[idx].view);
                        let copy_w = bd_tex.width;
                        let copy_h = bd_tex.height;
                        encoder.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: active_tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyTextureInfo {
                                texture: &bd_tex.snap_tex,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::Extent3d {
                                width: copy_w,
                                height: copy_h,
                                depth_or_array_layers: 1,
                            },
                        );

                        let scale_offset = (bd_item.blur_px * 0.22).clamp(0.6, 3.0);
                        let hw = (copy_w / 2).max(1) as f32;
                        let hh = (copy_h / 2).max(1) as f32;
                        let qw = (copy_w / 4).max(1) as f32;
                        let qh = (copy_h / 4).max(1) as f32;

                        let run_kawase = |encoder: &mut wgpu::CommandEncoder,
                                          pipeline: &wgpu::RenderPipeline,
                                          src_view: &wgpu::TextureView,
                                          dst_view: &wgpu::TextureView,
                                          offset: [f32; 2],
                                          label: &str| {
                            let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("ui_core_kawase_u"),
                                size: std::mem::size_of::<BackdropUniform>() as u64,
                                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                                mapped_at_creation: false,
                            });
                            let u = BackdropUniform {
                                rect: [0.0; 4],
                                radii: [0.0; 4],
                                texel_offset: offset,
                                clip_id: 0,
                                motion_id: 0,
                            };
                            queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&u));
                            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some(label),
                                layout: &self.layer_bgl,
                                entries: &[
                                    wgpu::BindGroupEntry {
                                        binding: 0,
                                        resource: ubuf.as_entire_binding(),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 1,
                                        resource: wgpu::BindingResource::TextureView(src_view),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 2,
                                        resource: wgpu::BindingResource::Sampler(
                                            &self.layer_sampler,
                                        ),
                                    },
                                ],
                            });
                            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some(label),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: dst_view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Load,
                                        store: wgpu::StoreOp::Store,
                                    },
                                })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                            pass.set_pipeline(pipeline);
                            pass.set_bind_group(0, &frame_bg, &[]);
                            pass.set_bind_group(1, &bg, &[]);
                            pass.draw(0..3, 0..1);
                        };

                        run_kawase(
                            encoder,
                            &self.kawase_down_pipeline,
                            &bd_tex.snap_view,
                            &bd_tex.half_view,
                            [scale_offset / vp_w, scale_offset / vp_h],
                            "ui_core_kawase_down1",
                        );
                        let final_blur_view = if bd_item.blur_px > 5.0 {
                            run_kawase(
                                encoder,
                                &self.kawase_down_pipeline,
                                &bd_tex.half_view,
                                &bd_tex.quarter_view,
                                [scale_offset / hw, scale_offset / hh],
                                "ui_core_kawase_down2",
                            );
                            run_kawase(
                                encoder,
                                &self.kawase_up_pipeline,
                                &bd_tex.quarter_view,
                                &bd_tex.up_view,
                                [scale_offset / qw, scale_offset / qh],
                                "ui_core_kawase_up1",
                            );
                            &bd_tex.up_view
                        } else {
                            &bd_tex.half_view
                        };

                        let comp_ubuf = device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("ui_core_bd_comp_u"),
                            size: std::mem::size_of::<BackdropUniform>() as u64,
                            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        });
                        let comp_u = BackdropUniform {
                            rect: bd_item.rect,
                            radii: bd_item.radii,
                            texel_offset: [0.0, 0.0],
                            clip_id: bd_item.clip_id,
                            motion_id: bd_item.motion_id,
                        };
                        queue.write_buffer(&comp_ubuf, 0, bytemuck::bytes_of(&comp_u));
                        let comp_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("ui_core_bd_comp_bg"),
                            layout: &self.layer_bgl,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: comp_ubuf.as_entire_binding(),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(final_blur_view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::Sampler(&self.layer_sampler),
                                },
                            ],
                        });
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("ui_core_bd_composite"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: active_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&self.backdrop_comp_pipeline);
                        pass.set_bind_group(0, &frame_bg, &[]);
                        pass.set_bind_group(1, &comp_bg, &[]);
                        pass.draw(0..6, 0..1);
                    }
                    cursor += 1;
                }
                _ => {
                    let start = cursor;
                    while cursor < plan.batches.len()
                        && !matches!(
                            plan.batches[cursor],
                            RenderBatch::PushLayer { .. }
                                | RenderBatch::PopLayer
                                | RenderBatch::BackdropBlur(_)
                        )
                    {
                        cursor += 1;
                    }
                    let active_view = layer_stack
                        .last()
                        .map_or(target_view, |&(idx, _)| &self.layer_pool.slots[idx].view);
                    let load = if layer_stack.is_empty() && !root_cleared {
                        root_cleared = true;
                        wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear_premul[0] as f64,
                            g: clear_premul[1] as f64,
                            b: clear_premul[2] as f64,
                            a: clear_premul[3] as f64,
                        })
                    } else {
                        wgpu::LoadOp::Load
                    };
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("ui_core_segment_pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: active_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    for batch in &plan.batches[start..cursor] {
                        self.record_batch(
                            &mut pass,
                            *batch,
                            &frame_bg,
                            &quad_bg,
                            &glyph_bg,
                            atlas_pool,
                            &chart_resources,
                            &image_resources,
                        );
                    }
                }
            }
        }
        chart_tris
    }

    #[allow(clippy::too_many_arguments)]
    fn record_batch<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        batch: RenderBatch,
        frame_bg: &'a wgpu::BindGroup,
        quad_bg: &'a wgpu::BindGroup,
        glyph_bg: &'a wgpu::BindGroup,
        atlas_pool: &'a GpuAtlasPool,
        charts: &'a [(wgpu::Buffer, wgpu::Buffer, wgpu::BindGroup, u32)],
        images: &'a [Option<wgpu::BindGroup>],
    ) {
        match batch {
            RenderBatch::SolidQuads { start, count } => {
                if count == 0 {
                    return;
                }
                pass.set_pipeline(&self.solid_pipeline);
                pass.set_bind_group(0, frame_bg, &[]);
                pass.set_bind_group(1, quad_bg, &[]);
                pass.draw(0..6, start..(start + count));
            }
            RenderBatch::EffectQuads { start, count } => {
                if count == 0 {
                    return;
                }
                pass.set_pipeline(&self.effect_pipeline);
                pass.set_bind_group(0, frame_bg, &[]);
                pass.set_bind_group(1, quad_bg, &[]);
                pass.draw(0..6, start..(start + count));
            }
            RenderBatch::GlyphQuads {
                start,
                count,
                page,
                is_color,
                ..
            } => {
                if count == 0 {
                    return;
                }
                if is_color {
                    pass.set_pipeline(&self.glyph_color_pipeline);
                } else {
                    pass.set_pipeline(&self.glyph_mask_pipeline);
                }
                pass.set_bind_group(0, frame_bg, &[]);
                pass.set_bind_group(1, glyph_bg, &[]);
                pass.set_bind_group(2, atlas_pool.bind_group_for(page), &[]);
                pass.draw(0..6, start..(start + count));
            }
            RenderBatch::Chart(idx) => {
                if let Some((vb, ib, bg, index_count)) = charts.get(idx as usize)
                    && *index_count > 0
                {
                    pass.set_pipeline(&self.chart_pipeline);
                    pass.set_bind_group(0, frame_bg, &[]);
                    pass.set_bind_group(1, bg, &[]);
                    pass.set_vertex_buffer(0, vb.slice(..));
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..*index_count, 0, 0..1);
                }
            }
            RenderBatch::Image(idx) => {
                if let Some(Some(bg)) = images.get(idx as usize) {
                    pass.set_pipeline(&self.image_pipeline);
                    pass.set_bind_group(0, frame_bg, &[]);
                    pass.set_bind_group(1, bg, &[]);
                    pass.draw(0..6, 0..1);
                }
            }
            RenderBatch::BackdropBlur(_)
            | RenderBatch::PushLayer { .. }
            | RenderBatch::PopLayer => {}
        }
    }
}

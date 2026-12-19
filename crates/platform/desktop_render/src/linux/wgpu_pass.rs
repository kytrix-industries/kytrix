use std::mem::size_of;

use ahash::AHashMap;
use bytemuck::Pod;
use smallvec::SmallVec;
use wgpu::*;

use crate::{
    capacity::{
        AUX_TARGET_QUANTUM, quantize_aux_capacity, rects_overlap_padded, should_trim_capacity,
        uv_subregion_params,
    },
    packet::{
        AtlasKind, AtlasSource, BackdropBlurItem, BatchPlan, EffectQuad, FramePacket,
        GpuAmbientBackdrop, GpuBrandLoader, GpuChartGlow, GpuChartVertex, GpuClipEntry,
        GpuMotionSlot, RenderBatch, ResourceId, TexQuad, TexSource,
    },
};

const LAYER_UBO_BYTES: u64 = 80;
const INITIAL_LAYER_UBO_SLOTS: u64 = 64;

fn set_pass_subviewport(pass: &mut RenderPass<'_>, vp: (u32, u32)) {
    let (w, h) = (vp.0.max(1), vp.1.max(1));
    pass.set_viewport(0.0, 0.0, w as f32, h as f32, 0.0, 1.0);
    pass.set_scissor_rect(0, 0, w, h);
}

pub(crate) fn tex_copy_info(texture: &Texture, x: u32, y: u32) -> TexelCopyTextureInfo<'_> {
    TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: Origin3d { x, y, z: 0 },
        aspect: TextureAspect::All,
    }
}
pub(crate) fn extent2d(w: u32, h: u32) -> Extent3d {
    Extent3d {
        width: w.max(1),
        height: h.max(1),
        depth_or_array_layers: 1,
    }
}
pub(crate) fn mk_buf(dev: &Device, size: u64, usage: BufferUsages) -> Buffer {
    dev.create_buffer(&BufferDescriptor {
        label: None,
        size,
        usage,
        mapped_at_creation: false,
    })
}
pub(crate) fn create_tex2d(
    dev: &Device,
    w: u32,
    h: u32,
    format: TextureFormat,
    usage: TextureUsages,
) -> (Texture, TextureView) {
    let tex = dev.create_texture(&TextureDescriptor {
        label: None,
        size: extent2d(w, h),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    (tex, view)
}
fn write_tex(
    q: &Queue,
    tex: &Texture,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    bytes_per_pixel: usize,
    pixels: &[u8],
) {
    q.write_texture(
        tex_copy_info(tex, x, y),
        pixels,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * bytes_per_pixel as u32),
            rows_per_image: Some(h),
        },
        extent2d(w, h),
    );
}
fn mk_bg<'a>(
    dev: &Device,
    layout: &BindGroupLayout,
    res: impl IntoIterator<Item = BindingResource<'a>>,
) -> BindGroup {
    let entries: Vec<_> = res
        .into_iter()
        .enumerate()
        .map(|(i, resource)| BindGroupEntry {
            binding: i as u32,
            resource,
        })
        .collect();
    dev.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}
fn buf_bg(dev: &Device, layout: &BindGroupLayout, bufs: &[&Buffer]) -> BindGroup {
    mk_bg(dev, layout, bufs.iter().map(|b| b.as_entire_binding()))
}
fn layer_bg(
    dev: &Device,
    layout: &BindGroupLayout,
    ubo: &Buffer,
    src: &TextureView,
    sampler: &Sampler,
) -> BindGroup {
    mk_bg(
        dev,
        layout,
        [
            BindingResource::Buffer(BufferBinding {
                buffer: ubo,
                offset: 0,
                size: BufferSize::new(LAYER_UBO_BYTES),
            }),
            BindingResource::TextureView(src),
            BindingResource::Sampler(sampler),
        ],
    )
}
fn rgba_tex_bg(
    dev: &Device,
    bgl: &BindGroupLayout,
    samp: &Sampler,
    format: TextureFormat,
    w: u32,
    h: u32,
) -> (Texture, BindGroup) {
    let (tex, view) = create_tex2d(
        dev,
        w,
        h,
        format,
        TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
    );
    let bg = mk_bg(
        dev,
        bgl,
        [
            BindingResource::TextureView(&view),
            BindingResource::Sampler(samp),
        ],
    );
    (tex, bg)
}
fn begin_pass<'a>(
    enc: &'a mut CommandEncoder,
    view: &'a TextureView,
    load: LoadOp<Color>,
) -> RenderPass<'a> {
    enc.begin_render_pass(&RenderPassDescriptor {
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}
fn tex_samp_entries(tb: u32, sb: u32) -> [BindGroupLayoutEntry; 2] {
    [
        BindGroupLayoutEntry {
            binding: tb,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        BindGroupLayoutEntry {
            binding: sb,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Sampler(SamplerBindingType::Filtering),
            count: None,
        },
    ]
}

struct DynBuf(Buffer, u64, BufferUsages);
impl DynBuf {
    fn new(dev: &Device, min: u64, usage: BufferUsages) -> Self {
        let cap = min.max(64).next_power_of_two();
        Self(mk_buf(dev, cap, usage | BufferUsages::COPY_DST), cap, usage)
    }
    fn write_bytes(&mut self, dev: &Device, q: &Queue, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return false;
        }
        let realloc = bytes.len() as u64 > self.1;
        if realloc {
            self.1 = (bytes.len() as u64).next_power_of_two();
            self.0 = mk_buf(dev, self.1, self.2 | BufferUsages::COPY_DST);
        }
        q.write_buffer(&self.0, 0, bytes);
        realloc
    }
    fn write_slice<T: Pod + Default>(&mut self, dev: &Device, q: &Queue, sl: &[T]) -> bool {
        let fb = [T::default()];
        self.write_bytes(
            dev,
            q,
            bytemuck::cast_slice(if sl.is_empty() { &fb } else { sl }),
        )
    }
}

macro_rules! const_idx { ($($n:ident = $v:expr),* $(,)?) => { $(const $n: usize = $v;)* }; }
const_idx!(
    B_CLIPS = 0,
    B_MOTIONS = 1,
    B_QUADS = 2,
    B_TEX = 3,
    B_CVB = 4,
    B_CIB = 5,
    B_CMETA = 6,
    B_CGLOW = 7,
    B_BLOADER = 8
);
const_idx!(
    BG_FRAME = 0,
    BG_QUAD = 1,
    BG_TEX = 2,
    BG_CHART = 3,
    BG_CGLOW = 4,
    BG_BLOADER = 5
);
const_idx!(
    P_QUAD = 0,
    P_TEX = 1,
    P_CHART = 2,
    P_CHART_GLOW = 3,
    P_LAYER = 4,
    P_KAWASE_DOWN = 5,
    P_BD_COMP = 6,
    P_AMBIENT = 7,
    P_BRAND_LOADER = 8
);

struct BackdropTargets {
    cap: (u32, u32),
    snap_tex: Texture,
    views: [TextureView; 3],
    bgs: [BindGroup; 3],
}

struct BackdropSnapshotState {
    target_depth: usize,
    active_vp: (u32, u32),
    blur_px: Option<f32>,
    composited_rects: SmallVec<[[f32; 4]; 8]>,
}

pub(crate) struct RenderPipelines {
    pub format: TextureFormat,
    bgls: [BindGroupLayout; 5],
    pipes: [RenderPipeline; 9],
    linear_sampler: Sampler,
    atlas_pages: Vec<(Texture, BindGroup, AtlasKind, u64, u64)>,
    atlas_seq: u64,
    fallback_bg: BindGroup,
    frame_uniform: Buffer,
    ambient_uniform: Buffer,
    ambient_bg: BindGroup,
    layer_ubo: DynBuf,
    layer_ubo_stride: u32,
    layer_ubo_staging: Vec<u8>,
    bufs: [DynBuf; 9],
    bgs: [BindGroup; 6],
    chart_ranges: Vec<(u32, u32, i32)>,
    chart_tris: usize,
    image_keys: Vec<Option<(ResourceId, u32, u32)>>,
    uploaded_gen: u64,
    backdrop: Option<BackdropTargets>,
    layers: (u32, u32, Vec<(Texture, TextureView, BindGroup)>),
    image_cache: AHashMap<(ResourceId, u32, u32), (Texture, BindGroup)>,
    chart_scratch: (Vec<GpuChartVertex>, Vec<u32>),
    #[cfg(test)]
    aux_alloc_gen: u64,
    #[cfg(test)]
    layer_ubo_alloc_gen: u64,
    #[cfg(test)]
    backdrop_copy_count: u64,
    kawase_pass_count: u64,
}

impl RenderPipelines {
    pub(crate) fn new(dev: &Device, q: &Queue, format: TextureFormat) -> Self {
        let be = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let (ro, uni) = (
            |b| be(b, BufferBindingType::Storage { read_only: true }),
            |b| be(b, BufferBindingType::Uniform),
        );
        let dyn_uni = BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: BufferSize::new(LAYER_UBO_BYTES),
            },
            count: None,
        };
        let mk_bgl = |entries: &[BindGroupLayoutEntry]| {
            dev.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let [t1, s2] = tex_samp_entries(1, 2);
        let bgls = [
            mk_bgl(&[uni(0), ro(1), ro(2)]),
            mk_bgl(&[ro(0)]),
            mk_bgl(&[dyn_uni, t1, s2]),
            mk_bgl(&tex_samp_entries(0, 1)),
            mk_bgl(&[uni(0)]),
        ];
        macro_rules! sh {
            ($f:literal) => {
                dev.create_shader_module(ShaderModuleDescriptor {
                    label: None,
                    source: ShaderSource::Wgsl(
                        concat!(include_str!("shaders/common.wgsl"), "\n", include_str!($f)).into(),
                    ),
                })
            };
        }
        let sh = [
            sh!("shaders/quad.wgsl"),
            sh!("shaders/tex.wgsl"),
            sh!("shaders/chart.wgsl"),
            sh!("shaders/chart_glow.wgsl"),
            sh!("shaders/backdrop.wgsl"),
            sh!("shaders/ambient.wgsl"),
            sh!("shaders/brand_loader.wgsl"),
        ];
        let mk_pl = |ls: &[Option<&BindGroupLayout>]| {
            dev.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: ls,
                immediate_size: 0,
            })
        };
        let pls = [
            mk_pl(&[Some(&bgls[0]), Some(&bgls[1])]),
            mk_pl(&[Some(&bgls[0]), Some(&bgls[1]), Some(&bgls[3])]),
            mk_pl(&[Some(&bgls[0]), Some(&bgls[2])]),
            mk_pl(&[Some(&bgls[0]), Some(&bgls[4])]),
        ];
        let chart_vbl = VertexBufferLayout {
            array_stride: size_of::<GpuChartVertex>() as u64,
            step_mode: VertexStepMode::Vertex,
            attributes: &vertex_attr_array![0 => Float32x2, 1 => Float32x4, 2 => Float32, 3 => Float32],
        };
        let spec = [
            (0, 0, "vs_quad", "fs_quad", false, true),
            (1, 1, "vs_tex", "fs_tex", false, true),
            (0, 2, "vs_chart", "fs_chart", true, true),
            (0, 3, "vs_chart_glow", "fs_chart_glow", false, true),
            (2, 4, "vs_fullscreen", "fs_layer", false, true),
            (2, 4, "vs_fullscreen", "fs_kawase_down", false, false),
            (
                2,
                4,
                "vs_backdrop_composite",
                "fs_backdrop_composite",
                false,
                true,
            ),
            (3, 5, "vs_ambient", "fs_ambient", false, false),
            (0, 6, "vs_brand_loader", "fs_brand_loader", false, true),
        ];
        let pipes = std::array::from_fn(|i| {
            let (pi, si, vs, fs, cvb, pm) = spec[i];
            let target = [Some(ColorTargetState {
                format,
                blend: Some(if pm {
                    BlendState::PREMULTIPLIED_ALPHA_BLENDING
                } else {
                    BlendState::REPLACE
                }),
                write_mask: ColorWrites::ALL,
            })];
            let vb = [Some(chart_vbl.clone())];
            dev.create_render_pipeline(&RenderPipelineDescriptor {
                label: None,
                layout: Some(&pls[pi]),
                vertex: VertexState {
                    module: &sh[si],
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: if cvb { &vb } else { &[] },
                },
                fragment: Some(FragmentState {
                    module: &sh[si],
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &target,
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        });
        let linear_sampler = dev.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let (fb_tex, fallback_bg) = rgba_tex_bg(
            dev,
            &bgls[3],
            &linear_sampler,
            TextureFormat::Rgba8Unorm,
            1,
            1,
        );
        write_tex(q, &fb_tex, 0, 0, 1, 1, 4, &[0; 4]);
        let frame_uniform = mk_buf(dev, 16, BufferUsages::UNIFORM | BufferUsages::COPY_DST);
        let ambient_uniform = mk_buf(
            dev,
            size_of::<GpuAmbientBackdrop>() as u64,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let ambient_bg = buf_bg(dev, &bgls[4], &[&ambient_uniform]);
        let layer_ubo_stride = dev.limits().min_uniform_buffer_offset_alignment.max(256);
        let layer_ubo = DynBuf::new(
            dev,
            layer_ubo_stride as u64 * INITIAL_LAYER_UBO_SLOTS,
            BufferUsages::UNIFORM,
        );
        let su = BufferUsages::STORAGE;
        let bufs = [
            (64, size_of::<GpuClipEntry>(), su),
            (32, size_of::<GpuMotionSlot>(), su),
            (256, size_of::<EffectQuad>(), su),
            (1024, size_of::<TexQuad>(), su),
            (256, size_of::<GpuChartVertex>(), BufferUsages::VERTEX),
            (512, 4, BufferUsages::INDEX),
            (16, 16, su),
            (16, size_of::<GpuChartGlow>(), su),
            (16, size_of::<GpuBrandLoader>(), su),
        ]
        .map(|(n, sz, u)| DynBuf::new(dev, sz as u64 * n, u));
        let bgs = [
            buf_bg(
                dev,
                &bgls[0],
                &[&frame_uniform, &bufs[B_CLIPS].0, &bufs[B_MOTIONS].0],
            ),
            buf_bg(dev, &bgls[1], &[&bufs[B_QUADS].0]),
            buf_bg(dev, &bgls[1], &[&bufs[B_TEX].0]),
            buf_bg(dev, &bgls[1], &[&bufs[B_CMETA].0]),
            buf_bg(dev, &bgls[1], &[&bufs[B_CGLOW].0]),
            buf_bg(dev, &bgls[1], &[&bufs[B_BLOADER].0]),
        ];
        Self {
            format,
            bgls,
            pipes,
            linear_sampler,
            atlas_pages: Vec::with_capacity(4),
            atlas_seq: 0,
            fallback_bg,
            frame_uniform,
            ambient_uniform,
            ambient_bg,
            layer_ubo,
            layer_ubo_stride,
            layer_ubo_staging: Vec::with_capacity(layer_ubo_stride as usize * 16),
            bufs,
            bgs,
            chart_ranges: Vec::new(),
            chart_tris: 0,
            image_keys: Vec::new(),
            uploaded_gen: 0,
            backdrop: None,
            layers: (0, 0, Vec::new()),
            image_cache: AHashMap::new(),
            chart_scratch: (Vec::new(), Vec::new()),
            #[cfg(test)]
            aux_alloc_gen: 0,
            #[cfg(test)]
            layer_ubo_alloc_gen: 0,
            #[cfg(test)]
            backdrop_copy_count: 0,
            kawase_pass_count: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn aux_alloc_generation(&self) -> u64 {
        self.aux_alloc_gen
    }

    #[cfg(test)]
    pub(crate) fn layer_ubo_alloc_generation(&self) -> u64 {
        self.layer_ubo_alloc_gen
    }

    #[cfg(test)]
    pub(crate) fn backdrop_copy_count(&self) -> u64 {
        self.backdrop_copy_count
    }

    pub(crate) fn kawase_pass_count(&self) -> u64 {
        self.kawase_pass_count
    }

    #[cfg(test)]
    pub(crate) fn backdrop_capacity(&self) -> Option<(u32, u32)> {
        self.backdrop.as_ref().map(|b| b.cap)
    }

    pub(crate) fn trim_idle_targets(&mut self, active: (u32, u32)) -> bool {
        let target = quantize_aux_capacity(active, (0, 0));
        let mut trimmed = false;
        if self
            .backdrop
            .as_ref()
            .is_some_and(|b| should_trim_capacity(b.cap, target, AUX_TARGET_QUANTUM))
        {
            self.backdrop = None;
            trimmed = true;
        }
        if !self.layers.2.is_empty()
            && should_trim_capacity((self.layers.0, self.layers.1), target, AUX_TARGET_QUANTUM)
        {
            self.layers = (0, 0, Vec::new());
            trimmed = true;
        }
        trimmed
    }

    fn rebuild_layer_bind_groups(&mut self, dev: &Device) {
        if let Some(bd) = self.backdrop.as_mut() {
            bd.bgs = std::array::from_fn(|i| {
                layer_bg(
                    dev,
                    &self.bgls[2],
                    &self.layer_ubo.0,
                    &bd.views[i],
                    &self.linear_sampler,
                )
            });
        }
        for slot in &mut self.layers.2 {
            slot.2 = layer_bg(
                dev,
                &self.bgls[2],
                &self.layer_ubo.0,
                &slot.1,
                &self.linear_sampler,
            );
        }
    }

    fn ensure_layer_ubo_slots(&mut self, dev: &Device, slots: usize) {
        if slots == 0 {
            return;
        }
        let needed = (slots as u64).saturating_mul(self.layer_ubo_stride as u64);
        if needed > self.layer_ubo.1 {
            let next_cap = needed.next_power_of_two();
            self.layer_ubo.1 = next_cap;
            self.layer_ubo.0 = mk_buf(
                dev,
                next_cap,
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            );
            self.rebuild_layer_bind_groups(dev);
            #[cfg(test)]
            {
                self.layer_ubo_alloc_gen += 1;
            }
        }
    }

    fn stage_layer_uniform(&mut self, val: &[f32; 20]) -> u32 {
        let offset = self.layer_ubo_staging.len();
        self.layer_ubo_staging
            .extend_from_slice(bytemuck::bytes_of(val));
        self.layer_ubo_staging
            .resize(offset + self.layer_ubo_stride as usize, 0);
        offset as u32
    }

    pub(crate) fn sync_atlas(&mut self, dev: &Device, q: &Queue, atlas: &dyn AtlasSource) -> u64 {
        if self.atlas_seq == atlas.current_seq() && self.atlas_pages.len() == atlas.page_count() {
            return 0;
        }
        let (mut uploaded, sz) = (0u64, atlas.page_size() as u32);
        let mut full_pages = vec![false; atlas.page_count()];
        let mut dirty_count = 0usize;
        let inc_ok = atlas
            .for_each_dirty_rect_since(self.atlas_seq, &mut |_| dirty_count += 1)
            .is_some();
        for (idx, full) in full_pages.iter_mut().enumerate() {
            let page_info = atlas.page_ref(idx as u16).expect("valid atlas page");
            let (kind, s, ep, rev, px) = (
                page_info.kind,
                page_info.size,
                page_info.epoch,
                page_info.revision,
                page_info.pixels,
            );
            let need_new = idx >= self.atlas_pages.len() || self.atlas_pages[idx].2 != kind;
            if need_new {
                let fmt = match kind {
                    AtlasKind::Mask => TextureFormat::R8Unorm,
                    AtlasKind::Color => TextureFormat::Rgba8UnormSrgb,
                };
                let (tex, bg) = rgba_tex_bg(dev, &self.bgls[3], &self.linear_sampler, fmt, sz, sz);
                if idx < self.atlas_pages.len() {
                    self.atlas_pages[idx] = (tex, bg, kind, 0, 0);
                } else {
                    self.atlas_pages.push((tex, bg, kind, 0, 0));
                }
            }
            let p = &mut self.atlas_pages[idx];
            if need_new || p.3 != ep || (!inc_ok && p.4 != rev) {
                let used_h = atlas.page_used_height(idx as u16).unwrap_or(s).clamp(1, s);
                let bpp = kind.bytes_per_pixel();
                let slice_len = used_h as usize * s as usize * bpp;
                write_tex(
                    q,
                    &p.0,
                    0,
                    0,
                    s as u32,
                    used_h as u32,
                    bpp,
                    &px[..slice_len],
                );
                p.3 = ep;
                uploaded += slice_len as u64;
                *full = true;
            }
            p.4 = rev;
        }
        if inc_ok && dirty_count > 0 {
            let _ = atlas.for_each_dirty_rect_since(self.atlas_seq, &mut |r| {
                let i = r.page as usize;
                if !full_pages[i]
                    && let Some(p) = self.atlas_pages.get(i)
                    && p.3 == r.epoch
                    && r.width > 0
                    && r.height > 0
                {
                    write_tex(
                        q,
                        &p.0,
                        r.x as u32,
                        r.y as u32,
                        r.width as u32,
                        r.height as u32,
                        p.2.bytes_per_pixel(),
                        r.pixels,
                    );
                    uploaded += r.pixels.len() as u64;
                }
            });
        }
        self.atlas_seq = atlas.current_seq();
        uploaded
    }

    fn upload_storage<T: Pod + Default>(
        &mut self,
        dev: &Device,
        q: &Queue,
        bi: usize,
        bgi: usize,
        sl: &[T],
    ) {
        if self.bufs[bi].write_slice(dev, q, sl) {
            self.bgs[bgi] = buf_bg(dev, &self.bgls[1], &[&self.bufs[bi].0]);
        }
    }

    pub(crate) fn record_frame(
        &mut self,
        dev: &Device,
        q: &Queue,
        enc: &mut CommandEncoder,
        target_tex: &Texture,
        target_view: &TextureView,
        packet: &FramePacket<'_>,
        plan: &BatchPlan,
        motion_only: bool,
    ) -> usize {
        let (tw, th) = (packet.viewport_px[0].max(1), packet.viewport_px[1].max(1));
        let (vp_w, vp_h) = (tw as f32, th as f32);
        let motion_fallback = [GpuMotionSlot::IDENTITY];
        let motion_slice = if packet.motion_slots.is_empty() {
            &motion_fallback[..]
        } else {
            packet.motion_slots
        };
        let mut frame_realloc =
            self.bufs[B_MOTIONS].write_bytes(dev, q, bytemuck::cast_slice(motion_slice));
        if let Some(amb) = packet.ambient_backdrop {
            q.write_buffer(&self.ambient_uniform, 0, bytemuck::bytes_of(&amb));
        }
        if !(motion_only && self.uploaded_gen == packet.generation && packet.generation != 0) {
            let fu = [vp_w, vp_h, 1.0 / vp_w, 1.0 / vp_h];
            q.write_buffer(&self.frame_uniform, 0, bytemuck::bytes_of(&fu));
            frame_realloc |= self.bufs[B_CLIPS].write_slice(dev, q, packet.clips);
            self.upload_storage(dev, q, B_QUADS, BG_QUAD, &plan.quads);
            self.upload_storage(dev, q, B_TEX, BG_TEX, &plan.tex_quads);
            self.upload_storage(dev, q, B_BLOADER, BG_BLOADER, packet.brand_loaders);
            self.upload_charts(dev, q, packet);
            self.upload_images(dev, q, packet);
            self.uploaded_gen = packet.generation;
        }
        if frame_realloc {
            self.bgs[BG_FRAME] = buf_bg(
                dev,
                &self.bgls[0],
                &[
                    &self.frame_uniform,
                    &self.bufs[B_CLIPS].0,
                    &self.bufs[B_MOTIONS].0,
                ],
            );
        }
        let cp = packet.clear_color_linear;
        let clear = Color {
            r: cp[0] as f64,
            g: cp[1] as f64,
            b: cp[2] as f64,
            a: cp[3] as f64,
        };
        let has_ambient = packet.ambient_backdrop.is_some();
        let root_vp = (
            tw.min(target_tex.width().max(1)),
            th.min(target_tex.height().max(1)),
        );
        let root_needs_full_clear =
            target_tex.width() > root_vp.0 || target_tex.height() > root_vp.1;
        let mut max_ubo_slots = 0usize;
        for b in &plan.batches {
            match b {
                RenderBatch::PushLayer { .. } => max_ubo_slots += 1,
                RenderBatch::BackdropBlur(_) => max_ubo_slots += 3,
                _ => {}
            }
        }
        self.ensure_layer_ubo_slots(dev, max_ubo_slots);
        self.ensure_aux_targets(
            dev,
            tw,
            th,
            !packet.backdrop_blurs.is_empty(),
            &plan.batches,
        );
        self.layer_ubo_staging.clear();
        let layer_vp = (tw.min(self.layers.0.max(1)), th.min(self.layers.1.max(1)));
        let (mut lstack, mut cleared, mut cur) = (Vec::<(usize, f32)>::new(), false, 0usize);
        let mut bd_cache: Option<BackdropSnapshotState> = None;
        let pop_layer = |s: &mut Self,
                         enc: &mut CommandEncoder,
                         st: &[(usize, f32)],
                         cl: &mut bool,
                         slot: usize,
                         op: f32| {
            let dst_vp = if st.is_empty() { root_vp } else { layer_vp };
            let (uv_scale, uv_min, uv_max) =
                uv_subregion_params(layer_vp, (s.layers.0, s.layers.1));
            let mut u = [0.0f32; 20];
            u[8] = op;
            (u[10], u[11]) = (uv_scale[0], uv_scale[1]);
            (u[12], u[13]) = (uv_min[0], uv_min[1]);
            (u[14], u[15]) = (uv_max[0], uv_max[1]);
            let dyn_off = s.stage_layer_uniform(&u);
            let dst = st.last().map_or(target_view, |&(i, _)| &s.layers.2[i].1);
            s.draw_layer_quad(
                enc,
                dst,
                dst_vp,
                st.is_empty()
                    .then_some((cl, clear, has_ambient, root_needs_full_clear)),
                LoadOp::Load,
                P_LAYER,
                &s.layers.2[slot].2,
                dyn_off,
                3,
            );
        };
        while cur < plan.batches.len() {
            match plan.batches[cur] {
                RenderBatch::PushLayer {
                    opacity, motion_id, ..
                } => {
                    bd_cache = None;
                    let op = if motion_id != 0 {
                        (opacity * packet.motion_slot(motion_id).opacity()).clamp(0.0, 1.0)
                    } else {
                        opacity
                    };
                    if op <= 0.0001 {
                        let mut depth = 1usize;
                        cur += 1;
                        while cur < plan.batches.len() && depth > 0 {
                            match plan.batches[cur] {
                                RenderBatch::PushLayer { .. } => depth += 1,
                                RenderBatch::PopLayer => depth -= 1,
                                _ => {}
                            }
                            cur += 1;
                        }
                        continue;
                    }
                    let slot = lstack.len();
                    let _ = begin_pass(
                        enc,
                        &self.layers.2[slot].1,
                        LoadOp::Clear(Color::TRANSPARENT),
                    );
                    lstack.push((slot, op));
                    cur += 1;
                }
                RenderBatch::PopLayer => {
                    bd_cache = None;
                    if let Some((slot, op)) = lstack.pop() {
                        pop_layer(self, enc, &lstack, &mut cleared, slot, op);
                    }
                    cur += 1;
                }
                RenderBatch::BackdropBlur(idx) => {
                    if lstack.is_empty() && !cleared {
                        let _ = self.open_target_pass(
                            enc,
                            target_view,
                            root_vp,
                            true,
                            &mut cleared,
                            clear,
                            has_ambient,
                            root_needs_full_clear,
                        );
                    }
                    if let Some(bd) = packet.backdrop_blurs.get(idx as usize) {
                        let target_slot = lstack.last().map(|&(i, _)| i);
                        let active_vp = if target_slot.is_some() {
                            layer_vp
                        } else {
                            root_vp
                        };
                        self.record_backdrop(
                            enc,
                            target_tex,
                            target_view,
                            target_slot,
                            lstack.len(),
                            active_vp,
                            bd,
                            &mut bd_cache,
                        );
                    }
                    cur += 1;
                }
                first => {
                    bd_cache = None;
                    let (dst, dst_vp) = lstack.last().map_or((target_view, root_vp), |&(i, _)| {
                        (&self.layers.2[i].1, layer_vp)
                    });
                    let mut pass = self.open_target_pass(
                        enc,
                        dst,
                        dst_vp,
                        lstack.is_empty(),
                        &mut cleared,
                        clear,
                        has_ambient,
                        root_needs_full_clear,
                    );
                    let mut next = Some(first);
                    while let Some(draw) = next.and_then(as_draw_batch) {
                        self.record_batch(&mut pass, draw);
                        cur += 1;
                        next = plan.batches.get(cur).copied();
                    }
                }
            }
        }
        while let Some((slot, op)) = lstack.pop() {
            pop_layer(self, enc, &lstack, &mut cleared, slot, op);
        }
        if !cleared {
            let _ = self.open_target_pass(
                enc,
                target_view,
                root_vp,
                true,
                &mut cleared,
                clear,
                has_ambient,
                root_needs_full_clear,
            );
        }
        if !self.layer_ubo_staging.is_empty() {
            q.write_buffer(&self.layer_ubo.0, 0, &self.layer_ubo_staging);
        }
        self.chart_tris
    }

    fn open_target_pass<'a>(
        &'a self,
        enc: &'a mut CommandEncoder,
        dst: &'a TextureView,
        dst_vp: (u32, u32),
        is_root: bool,
        cleared: &mut bool,
        clear: Color,
        has_ambient: bool,
        needs_full_clear: bool,
    ) -> RenderPass<'a> {
        let init_root = is_root && !*cleared;
        if init_root {
            *cleared = true;
        }
        let load = if !init_root {
            LoadOp::Load
        } else if has_ambient && !needs_full_clear {
            LoadOp::DontCare(unsafe { LoadOpDontCare::enabled() })
        } else {
            LoadOp::Clear(clear)
        };
        let mut pass = begin_pass(enc, dst, load);
        set_pass_subviewport(&mut pass, dst_vp);
        pass.set_bind_group(0, &self.bgs[BG_FRAME], &[]);
        if init_root && has_ambient {
            pass.set_pipeline(&self.pipes[P_AMBIENT]);
            pass.set_bind_group(1, &self.ambient_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        pass
    }

    fn ensure_aux_targets(
        &mut self,
        dev: &Device,
        tw: u32,
        th: u32,
        has_bd: bool,
        batches: &[RenderBatch],
    ) {
        if has_bd {
            let cur_cap = self.backdrop.as_ref().map_or((0, 0), |t| t.cap);
            let (cw, ch) = quantize_aux_capacity((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                let base = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
                let (snap_tex, snap) =
                    create_tex2d(dev, cw, ch, self.format, base | TextureUsages::COPY_DST);
                let views = [
                    snap,
                    create_tex2d(dev, (cw / 2).max(1), (ch / 2).max(1), self.format, base).1,
                    create_tex2d(dev, (cw / 4).max(1), (ch / 4).max(1), self.format, base).1,
                ];
                let bgs = std::array::from_fn(|i| {
                    layer_bg(
                        dev,
                        &self.bgls[2],
                        &self.layer_ubo.0,
                        &views[i],
                        &self.linear_sampler,
                    )
                });
                self.backdrop = Some(BackdropTargets {
                    cap: (cw, ch),
                    snap_tex,
                    views,
                    bgs,
                });
                #[cfg(test)]
                {
                    self.aux_alloc_gen += 1;
                }
            }
        }
        let mut md = 0usize;
        batches.iter().fold(0usize, |d, b| {
            let n = match b {
                RenderBatch::PushLayer { .. } => d + 1,
                RenderBatch::PopLayer => d.saturating_sub(1),
                _ => d,
            };
            md = md.max(n);
            n
        });
        if md > 0 {
            let cur_cap = (self.layers.0, self.layers.1);
            let (cw, ch) = quantize_aux_capacity((tw, th), cur_cap);
            if (cw, ch) != cur_cap {
                self.layers = (cw, ch, Vec::new());
            }
            let u = TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC;
            while self.layers.2.len() < md {
                let (tex, view) = create_tex2d(dev, cw, ch, self.format, u);
                let bg = layer_bg(
                    dev,
                    &self.bgls[2],
                    &self.layer_ubo.0,
                    &view,
                    &self.linear_sampler,
                );
                self.layers.2.push((tex, view, bg));
                #[cfg(test)]
                {
                    self.aux_alloc_gen += 1;
                }
            }
        }
    }

    fn record_backdrop(
        &mut self,
        enc: &mut CommandEncoder,
        root_tex: &Texture,
        root_view: &TextureView,
        target_slot: Option<usize>,
        target_depth: usize,
        active_vp: (u32, u32),
        bd: &BackdropBlurItem,
        cache: &mut Option<BackdropSnapshotState>,
    ) {
        let (c0, at_w, at_h) = {
            let b = self.backdrop.as_ref().expect("backdrop target");
            let at = target_slot.map_or(root_tex, |i| &self.layers.2[i].0);
            ((b.cap.0.max(1), b.cap.1.max(1)), at.width(), at.height())
        };
        let c1 = ((c0.0 / 2).max(1), (c0.1 / 2).max(1));
        let c2 = ((c0.0 / 4).max(1), (c0.1 / 4).max(1));
        let a0 = (
            active_vp.0.min(at_w).min(c0.0).max(1),
            active_vp.1.min(at_h).min(c0.1).max(1),
        );
        let a1 = ((a0.0 / 2).max(1).min(c1.0), (a0.1 / 2).max(1).min(c1.1));
        let a2 = ((a0.0 / 4).max(1).min(c2.0), (a0.1 / 4).max(1).min(c2.1));
        let blur_pad = (bd.blur_px * 2.5).ceil().max(16.0);
        let can_reuse_snap = bd.motion_id == 0
            && cache.as_ref().is_some_and(|st| {
                st.target_depth == target_depth
                    && st.active_vp == a0
                    && !st
                        .composited_rects
                        .iter()
                        .any(|&prev| rects_overlap_padded(prev, bd.rect, blur_pad))
            });
        let can_reuse_blur = can_reuse_snap
            && cache.as_ref().is_some_and(|st| {
                st.blur_px.is_some_and(|prev_blur| {
                    (prev_blur - bd.blur_px).abs() <= 1e-3
                        && (prev_blur > 5.0) == (bd.blur_px > 5.0)
                })
            });
        if !can_reuse_snap {
            let at = target_slot.map_or(root_tex, |i| &self.layers.2[i].0);
            let snap_tex = &self.backdrop.as_ref().expect("backdrop target").snap_tex;
            enc.copy_texture_to_texture(
                tex_copy_info(at, 0, 0),
                tex_copy_info(snap_tex, 0, 0),
                extent2d(a0.0, a0.1),
            );
            #[cfg(test)]
            {
                self.backdrop_copy_count += 1;
            }
        }
        let off = (bd.blur_px * 0.28).clamp(0.6, 3.5);
        let use_quarter = bd.blur_px > 5.0;
        if !can_reuse_blur {
            let run_k = |s: &mut Self,
                         enc: &mut CommandEncoder,
                         src_idx: usize,
                         dst_idx: usize,
                         src_active: (u32, u32),
                         src_cap: (u32, u32),
                         dst_active: (u32, u32)| {
                let (uv_scale, uv_min, uv_max) = uv_subregion_params(src_active, src_cap);
                let mut u = [0.0f32; 20];
                (u[8], u[9]) = (off / src_cap.0 as f32, off / src_cap.1 as f32);
                (u[10], u[11]) = (uv_scale[0], uv_scale[1]);
                (u[12], u[13]) = (uv_min[0], uv_min[1]);
                (u[14], u[15]) = (uv_max[0], uv_max[1]);
                let dyn_off = s.stage_layer_uniform(&u);
                let bd_t = s.backdrop.as_ref().expect("backdrop target");
                s.draw_layer_quad(
                    enc,
                    &bd_t.views[dst_idx],
                    dst_active,
                    None,
                    LoadOp::DontCare(unsafe { LoadOpDontCare::enabled() }),
                    P_KAWASE_DOWN,
                    &bd_t.bgs[src_idx],
                    dyn_off,
                    3,
                );
                s.kawase_pass_count += 1;
            };
            run_k(self, enc, 0, 1, a0, c0, a1);
            if use_quarter {
                run_k(self, enc, 1, 2, a1, c1, a2);
            }
        }
        let (final_idx, f_active, f_cap) = if use_quarter {
            (2usize, a2, c2)
        } else {
            (1usize, a1, c1)
        };
        let (uv_scale, uv_min, uv_max) = uv_subregion_params(f_active, f_cap);
        let (r, rd) = (bd.rect, bd.radii);
        let u = [
            r[0],
            r[1],
            r[2],
            r[3],
            rd[0],
            rd[1],
            rd[2],
            rd[3],
            0.0,
            0.0,
            uv_scale[0],
            uv_scale[1],
            uv_min[0],
            uv_min[1],
            uv_max[0],
            uv_max[1],
            f32::from_bits(bd.clip_id),
            f32::from_bits(bd.motion_id),
            0.0,
            0.0,
        ];
        let dyn_off = self.stage_layer_uniform(&u);
        let av = target_slot.map_or(root_view, |i| &self.layers.2[i].1);
        let src_bg = &self.backdrop.as_ref().expect("backdrop target").bgs[final_idx];
        self.draw_layer_quad(
            enc,
            av,
            a0,
            None,
            LoadOp::Load,
            P_BD_COMP,
            src_bg,
            dyn_off,
            6,
        );
        if bd.motion_id != 0 {
            *cache = None;
        } else if can_reuse_snap {
            if let Some(st) = cache.as_mut() {
                st.blur_px = Some(bd.blur_px);
                st.composited_rects.push(bd.rect);
            }
        } else {
            let mut rects = SmallVec::new();
            rects.push(bd.rect);
            *cache = Some(BackdropSnapshotState {
                target_depth,
                active_vp: a0,
                blur_px: Some(bd.blur_px),
                composited_rects: rects,
            });
        }
    }

    fn upload_charts(&mut self, dev: &Device, q: &Queue, packet: &FramePacket<'_>) {
        self.chart_ranges.clear();
        self.chart_tris = 0;
        self.chart_scratch.0.clear();
        self.chart_scratch.1.clear();
        let mut cmeta = Vec::with_capacity(packet.charts.len());
        for ch in packet.charts {
            let (bv, fi, ic) = (
                self.chart_scratch.0.len() as i32,
                self.chart_scratch.1.len() as u32,
                ch.tess.indices.len() as u32,
            );
            self.chart_tris += ch.tess.indices.len() / 3;
            self.chart_scratch.0.extend_from_slice(&ch.tess.vertices);
            self.chart_scratch.1.extend_from_slice(&ch.tess.indices);
            cmeta.push([ch.clip_id, ch.motion_id, 0, 0]);
            self.chart_ranges.push((fi, ic, bv));
        }
        self.bufs[B_CVB].write_bytes(dev, q, bytemuck::cast_slice(&self.chart_scratch.0));
        self.bufs[B_CIB].write_bytes(dev, q, bytemuck::cast_slice(&self.chart_scratch.1));
        self.upload_storage(dev, q, B_CMETA, BG_CHART, &cmeta);
        self.upload_storage(dev, q, B_CGLOW, BG_CGLOW, packet.chart_glows);
    }

    fn upload_images(&mut self, dev: &Device, q: &Queue, packet: &FramePacket<'_>) {
        if self.image_cache.len() > 512 {
            self.image_cache.clear();
        }
        self.image_keys.clear();
        for (rid, img) in packet.images {
            let need = (img.width as usize)
                .saturating_mul(img.height as usize)
                .saturating_mul(4);
            if need == 0 || img.pixels.len() < need {
                self.image_keys.push(None);
                continue;
            }
            let key = (*rid, img.width, img.height);
            self.image_cache.entry(key).or_insert_with(|| {
                let (tex, bg) = rgba_tex_bg(
                    dev,
                    &self.bgls[3],
                    &self.linear_sampler,
                    TextureFormat::Rgba8UnormSrgb,
                    img.width,
                    img.height,
                );
                write_tex(q, &tex, 0, 0, img.width, img.height, 4, &img.pixels[..need]);
                (tex, bg)
            });
            self.image_keys.push(Some(key));
        }
    }

    fn draw_layer_quad(
        &self,
        enc: &mut CommandEncoder,
        dst: &TextureView,
        dst_vp: (u32, u32),
        init: Option<(&mut bool, Color, bool, bool)>,
        load_op: LoadOp<Color>,
        pipe: usize,
        src_bg: &BindGroup,
        dyn_offset: u32,
        verts: u32,
    ) {
        let mut pass = match init {
            Some((cl, clear, has_amb, needs_full_clear)) => {
                self.open_target_pass(enc, dst, dst_vp, true, cl, clear, has_amb, needs_full_clear)
            }
            None => {
                let mut pass = begin_pass(enc, dst, load_op);
                set_pass_subviewport(&mut pass, dst_vp);
                pass.set_bind_group(0, &self.bgs[BG_FRAME], &[]);
                pass
            }
        };
        pass.set_pipeline(&self.pipes[pipe]);
        pass.set_bind_group(1, src_bg, &[dyn_offset]);
        pass.draw(0..verts, 0..1);
    }

    fn record_batch<'a>(&'a self, pass: &mut RenderPass<'a>, batch: DrawBatch) {
        match batch {
            DrawBatch::Quads { start, count } => {
                pass.set_pipeline(&self.pipes[P_QUAD]);
                pass.set_bind_group(1, &self.bgs[BG_QUAD], &[]);
                pass.draw(0..6, start..start + count);
            }
            DrawBatch::TexQuads {
                start,
                count,
                source,
            } => {
                let bg = match source {
                    TexSource::Atlas(p) => Some(
                        self.atlas_pages
                            .get(p as usize)
                            .map_or(&self.fallback_bg, |x| &x.1),
                    ),
                    TexSource::Image(i) => self
                        .image_keys
                        .get(i as usize)
                        .and_then(|k| k.and_then(|k| self.image_cache.get(&k)).map(|(_, bg)| bg)),
                };
                if let Some(bg) = bg {
                    pass.set_pipeline(&self.pipes[P_TEX]);
                    pass.set_bind_group(1, &self.bgs[BG_TEX], &[]);
                    pass.set_bind_group(2, bg, &[]);
                    pass.draw(0..6, start..start + count);
                }
            }
            DrawBatch::Chart(idx) => {
                if let Some(&(fi, ic, bv)) = self.chart_ranges.get(idx as usize)
                    && ic > 0
                {
                    pass.set_pipeline(&self.pipes[P_CHART]);
                    pass.set_bind_group(1, &self.bgs[BG_CHART], &[]);
                    pass.set_vertex_buffer(0, self.bufs[B_CVB].0.slice(..));
                    pass.set_index_buffer(self.bufs[B_CIB].0.slice(..), IndexFormat::Uint32);
                    pass.draw_indexed(fi..fi + ic, bv, idx..idx + 1);
                }
            }
            DrawBatch::ChartGlows { start, count } => {
                if count > 0 {
                    pass.set_pipeline(&self.pipes[P_CHART_GLOW]);
                    pass.set_bind_group(1, &self.bgs[BG_CGLOW], &[]);
                    pass.draw(0..6, start..start + count);
                }
            }
            DrawBatch::BrandLoaders { start, count } => {
                pass.set_pipeline(&self.pipes[P_BRAND_LOADER]);
                pass.set_bind_group(1, &self.bgs[BG_BLOADER], &[]);
                pass.draw(0..6, start..start + count);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum DrawBatch {
    Quads {
        start: u32,
        count: u32,
    },
    TexQuads {
        start: u32,
        count: u32,
        source: TexSource,
    },
    Chart(u32),
    ChartGlows {
        start: u32,
        count: u32,
    },
    BrandLoaders {
        start: u32,
        count: u32,
    },
}

fn as_draw_batch(batch: RenderBatch) -> Option<DrawBatch> {
    match batch {
        RenderBatch::Quads { start, count } => Some(DrawBatch::Quads { start, count }),
        RenderBatch::TexQuads {
            start,
            count,
            source,
        } => Some(DrawBatch::TexQuads {
            start,
            count,
            source,
        }),
        RenderBatch::Chart(idx) => Some(DrawBatch::Chart(idx)),
        RenderBatch::ChartGlows { start, count } => Some(DrawBatch::ChartGlows { start, count }),
        RenderBatch::BrandLoaders { start, count } => {
            Some(DrawBatch::BrandLoaders { start, count })
        }
        RenderBatch::PushLayer { .. } | RenderBatch::PopLayer | RenderBatch::BackdropBlur(_) => {
            None
        }
    }
}

use std::mem::size_of;

use ahash::AHashMap;
use bytemuck::Pod;
use wgpu::*;

use crate::{
    animation::{GpuMotionSlot, MotionTable},
    chart::{GpuChartGlow, GpuChartVertex},
    resources::ResourceId,
    scene::{
        BackdropBlurItem, BatchPlan, DisplayList, EffectQuad, GpuAmbientBackdrop, GpuClipEntry,
        RenderBatch, TexQuad, TexSource,
    },
    text::atlas::{AtlasKind, GlyphAtlas},
};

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
fn write_rgba8(q: &Queue, tex: &Texture, x: u32, y: u32, w: u32, h: u32, pixels: &[u8]) {
    q.write_texture(
        tex_copy_info(tex, x, y),
        pixels,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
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
    B_CGLOW = 7
);
const_idx!(BG_FRAME = 0, BG_QUAD = 1, BG_TEX = 2, BG_CHART = 3, BG_CGLOW = 4);
const_idx!(
    P_QUAD = 0,
    P_TEX = 1,
    P_CHART = 2,
    P_CHART_GLOW = 3,
    P_LAYER = 4,
    P_KAWASE_DOWN = 5,
    P_BD_COMP = 6,
    P_AMBIENT = 7
);

pub(crate) struct RenderPipelines {
    pub format: TextureFormat,
    bgls: [BindGroupLayout; 5],
    pipes: [RenderPipeline; 8],
    linear_sampler: Sampler,
    atlas_pages: Vec<(Texture, BindGroup, AtlasKind, u64, u64)>,
    atlas_seq: u64,
    fallback_bg: BindGroup,
    frame_uniform: Buffer,
    ambient_uniform: Buffer,
    ambient_bg: BindGroup,
    bufs: [DynBuf; 8],
    bgs: [BindGroup; 5],
    chart_ranges: Vec<(u32, u32, i32)>,
    chart_tris: usize,
    image_keys: Vec<Option<(ResourceId, u32, u32)>>,
    uploaded_gen: u64,
    backdrop: Option<(u32, u32, Texture, [TextureView; 3])>,
    layers: (u32, u32, Vec<(Texture, TextureView)>),
    image_cache: AHashMap<(ResourceId, u32, u32), (Texture, BindGroup)>,
    chart_scratch: (Vec<GpuChartVertex>, Vec<u32>),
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
            mk_bgl(&[uni(0), t1, s2]),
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
        write_rgba8(q, &fb_tex, 0, 0, 1, 1, &[0; 4]);
        let frame_uniform = mk_buf(dev, 16, BufferUsages::UNIFORM | BufferUsages::COPY_DST);
        let ambient_uniform = mk_buf(
            dev,
            size_of::<GpuAmbientBackdrop>() as u64,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let ambient_bg = buf_bg(dev, &bgls[4], &[&ambient_uniform]);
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
        }
    }

    pub(crate) fn sync_atlas(&mut self, dev: &Device, q: &Queue, atlas: &mut GlyphAtlas) -> u64 {
        if self.atlas_seq == atlas.current_seq() && self.atlas_pages.len() == atlas.page_count() {
            return 0;
        }
        let (mut uploaded, sz) = (0u64, atlas.page_size() as u32);
        let mut full_pages = vec![false; atlas.page_count()];
        let inc_ok = atlas.dirty_since(self.atlas_seq).is_some();
        for (idx, full) in full_pages.iter_mut().enumerate() {
            let (kind, s, ep, rev, px) = atlas.page_info(idx as u16).expect("valid atlas page");
            let need_new = idx >= self.atlas_pages.len() || self.atlas_pages[idx].2 != kind;
            if need_new {
                let fmt = match kind {
                    AtlasKind::Mask => TextureFormat::Rgba8Unorm,
                    AtlasKind::Color => TextureFormat::Rgba8UnormSrgb,
                };
                let (tex, bg) =
                    rgba_tex_bg(dev, &self.bgls[3], &self.linear_sampler, fmt, sz, sz);
                if idx < self.atlas_pages.len() {
                    self.atlas_pages[idx] = (tex, bg, kind, 0, 0);
                } else {
                    self.atlas_pages.push((tex, bg, kind, 0, 0));
                }
            }
            let p = &mut self.atlas_pages[idx];
            if need_new || p.3 != ep || (!inc_ok && p.4 != rev) {
                write_rgba8(q, &p.0, 0, 0, s as u32, s as u32, px);
                p.3 = ep;
                uploaded += px.len() as u64;
                *full = true;
            }
            p.4 = rev;
        }
        if let Some(rects) = atlas.dirty_since(self.atlas_seq) {
            for r in rects {
                let i = r.page as usize;
                if !full_pages[i]
                    && let Some(p) = self.atlas_pages.get(i)
                    && p.3 == r.epoch
                    && r.width > 0
                    && r.height > 0
                {
                    write_rgba8(
                        q,
                        &p.0,
                        r.x as u32,
                        r.y as u32,
                        r.width as u32,
                        r.height as u32,
                        &r.pixels,
                    );
                    uploaded += r.pixels.len() as u64;
                }
            }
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
        dl: &DisplayList,
        plan: &BatchPlan,
        motion: &MotionTable,
        motion_only: bool,
    ) -> usize {
        let (tw, th) = (dl.viewport_px[0].max(1), dl.viewport_px[1].max(1));
        let (vp_w, vp_h) = (tw as f32, th as f32);
        let mut frame_realloc =
            self.bufs[B_MOTIONS].write_bytes(dev, q, bytemuck::cast_slice(motion.slots()));
        if let Some(amb) = dl.ambient_backdrop {
            q.write_buffer(&self.ambient_uniform, 0, bytemuck::bytes_of(&amb));
        }
        if !(motion_only && self.uploaded_gen == dl.generation && dl.generation != 0) {
            let fu = [vp_w, vp_h, 1.0 / vp_w, 1.0 / vp_h];
            q.write_buffer(&self.frame_uniform, 0, bytemuck::bytes_of(&fu));
            frame_realloc |= self.bufs[B_CLIPS].write_slice(dev, q, &dl.clips);
            self.upload_storage(dev, q, B_QUADS, BG_QUAD, &plan.quads);
            self.upload_storage(dev, q, B_TEX, BG_TEX, &plan.tex_quads);
            self.upload_charts(dev, q, dl);
            self.upload_images(dev, q, dl);
            self.uploaded_gen = dl.generation;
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
        let cp = dl.clear_color.to_premul_linear();
        let clear = Color {
            r: cp[0] as f64,
            g: cp[1] as f64,
            b: cp[2] as f64,
            a: cp[3] as f64,
        };
        let has_ambient = dl.ambient_backdrop.is_some();
        self.ensure_aux_targets(dev, tw, th, !dl.backdrop_blurs.is_empty(), &plan.batches);
        let (mut lstack, mut cleared, mut cur) = (Vec::<(usize, f32)>::new(), false, 0usize);
        let pop_layer = |s: &Self,
                         enc: &mut CommandEncoder,
                         st: &[(usize, f32)],
                         cl: &mut bool,
                         slot: usize,
                         op: f32| {
            let dst = st.last().map_or(target_view, |&(i, _)| &s.layers.2[i].1);
            let mut u = [0.0f32; 12];
            u[8] = op;
            s.draw_layer_quad(
                (dev, q, enc),
                dst,
                st.is_empty().then_some((cl, clear, has_ambient)),
                P_LAYER,
                &u,
                &s.layers.2[slot].1,
                3,
            );
        };
        while cur < plan.batches.len() {
            match plan.batches[cur] {
                RenderBatch::PushLayer {
                    opacity, motion_id, ..
                } => {
                    let op = if motion_id != 0 {
                        (opacity * motion.get(motion_id).opacity()).clamp(0.0, 1.0)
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
                            true,
                            &mut cleared,
                            clear,
                            has_ambient,
                        );
                    }
                    if let Some(bd) = dl.backdrop_blurs.get(idx as usize) {
                        let (at, av) =
                            lstack.last().map_or((target_tex, target_view), |&(i, _)| {
                                (&self.layers.2[i].0, &self.layers.2[i].1)
                            });
                        self.record_backdrop((dev, q, enc), at, av, bd, vp_w, vp_h);
                    }
                    cur += 1;
                }
                first => {
                    let dst = lstack
                        .last()
                        .map_or(target_view, |&(i, _)| &self.layers.2[i].1);
                    let mut pass = self.open_target_pass(
                        enc,
                        dst,
                        lstack.is_empty(),
                        &mut cleared,
                        clear,
                        has_ambient,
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
            let _ = self.open_target_pass(enc, target_view, true, &mut cleared, clear, has_ambient);
        }
        self.chart_tris
    }

    fn open_target_pass<'a>(
        &'a self,
        enc: &'a mut CommandEncoder,
        dst: &'a TextureView,
        is_root: bool,
        cleared: &mut bool,
        clear: Color,
        has_ambient: bool,
    ) -> RenderPass<'a> {
        let init_root = is_root && !*cleared;
        if init_root {
            *cleared = true;
        }
        let load = if !init_root {
            LoadOp::Load
        } else if has_ambient {
            LoadOp::DontCare(unsafe { LoadOpDontCare::enabled() })
        } else {
            LoadOp::Clear(clear)
        };
        let mut pass = begin_pass(enc, dst, load);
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
        if has_bd
            && self
                .backdrop
                .as_ref()
                .is_none_or(|t| (t.0, t.1) != (tw, th))
        {
            let base = TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING;
            let (snap_tex, snap) =
                create_tex2d(dev, tw, th, self.format, base | TextureUsages::COPY_DST);
            let views = [
                snap,
                create_tex2d(dev, tw / 2, th / 2, self.format, base).1,
                create_tex2d(dev, tw / 4, th / 4, self.format, base).1,
            ];
            self.backdrop = Some((tw, th, snap_tex, views));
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
            if (self.layers.0, self.layers.1) != (tw, th) {
                self.layers = (tw, th, Vec::new());
            }
            let u = TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC;
            while self.layers.2.len() < md {
                self.layers
                    .2
                    .push(create_tex2d(dev, tw, th, self.format, u));
            }
        }
    }

    fn record_backdrop(
        &self,
        (dev, q, enc): (&Device, &Queue, &mut CommandEncoder),
        at: &Texture,
        av: &TextureView,
        bd: &BackdropBlurItem,
        vp_w: f32,
        vp_h: f32,
    ) {
        let (bw, bh, snap_tex, views) = self.backdrop.as_ref().expect("backdrop target");
        let (cw, ch) = ((*bw).min(at.width()), (*bh).min(at.height()));
        enc.copy_texture_to_texture(
            tex_copy_info(at, 0, 0),
            tex_copy_info(snap_tex, 0, 0),
            extent2d(cw, ch),
        );
        let off = (bd.blur_px * 0.28).clamp(0.6, 3.5);
        let run_k = |enc: &mut CommandEncoder, s: usize, d: usize, ox, oy| {
            let mut u = [0.0f32; 12];
            (u[8], u[9]) = (ox, oy);
            self.draw_layer_quad(
                (dev, q, enc),
                &views[d],
                None,
                P_KAWASE_DOWN,
                &u,
                &views[s],
                3,
            );
        };
        run_k(enc, 0, 1, off / vp_w, off / vp_h);
        let fv = if bd.blur_px > 5.0 {
            run_k(
                enc,
                1,
                2,
                off / (bw / 2).max(1) as f32,
                off / (bh / 2).max(1) as f32,
            );
            &views[2]
        } else {
            &views[1]
        };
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
            f32::from_bits(bd.clip_id),
            f32::from_bits(bd.motion_id),
        ];
        self.draw_layer_quad((dev, q, enc), av, None, P_BD_COMP, &u, fv, 6);
    }

    fn upload_charts(&mut self, dev: &Device, q: &Queue, dl: &DisplayList) {
        self.chart_ranges.clear();
        self.chart_tris = 0;
        self.chart_scratch.0.clear();
        self.chart_scratch.1.clear();
        let mut cmeta = Vec::with_capacity(dl.charts.len());
        for ch in &dl.charts {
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
        self.upload_storage(dev, q, B_CGLOW, BG_CGLOW, &dl.chart_glows);
    }

    fn upload_images(&mut self, dev: &Device, q: &Queue, dl: &DisplayList) {
        if self.image_cache.len() > 512 {
            self.image_cache.clear();
        }
        self.image_keys.clear();
        for (rid, img) in &dl.images {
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
                write_rgba8(q, &tex, 0, 0, img.width, img.height, &img.pixels[..need]);
                (tex, bg)
            });
            self.image_keys.push(Some(key));
        }
    }

    fn draw_layer_quad(
        &self,
        (dev, q, enc): (&Device, &Queue, &mut CommandEncoder),
        dst: &TextureView,
        init: Option<(&mut bool, Color, bool)>,
        pipe: usize,
        val: &[f32; 12],
        src: &TextureView,
        verts: u32,
    ) {
        let ubuf = mk_buf(dev, 48, BufferUsages::UNIFORM | BufferUsages::COPY_DST);
        q.write_buffer(&ubuf, 0, bytemuck::bytes_of(val));
        let bg = mk_bg(
            dev,
            &self.bgls[2],
            [
                ubuf.as_entire_binding(),
                BindingResource::TextureView(src),
                BindingResource::Sampler(&self.linear_sampler),
            ],
        );
        let mut pass = match init {
            Some((cl, clear, has_amb)) => self.open_target_pass(enc, dst, true, cl, clear, has_amb),
            None => {
                let mut pass = begin_pass(enc, dst, LoadOp::Load);
                pass.set_bind_group(0, &self.bgs[BG_FRAME], &[]);
                pass
            }
        };
        pass.set_pipeline(&self.pipes[pipe]);
        pass.set_bind_group(1, &bg, &[]);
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
        RenderBatch::PushLayer { .. } | RenderBatch::PopLayer | RenderBatch::BackdropBlur(_) => {
            None
        }
    }
}

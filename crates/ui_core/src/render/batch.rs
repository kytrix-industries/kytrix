use crate::paint::instance::{
    CLIP_SINGLE_ITEM_DEPTH, GLYPH_RUN_BYTES, GRADIENT_NONE, GpuPrimitive, KIND_QUAD, KIND_SHADOW,
};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BatchDrawFlags {
    pub solid: bool,
    pub rounded: bool,
    pub shadow: bool,
    pub single_clip: bool,
    pub clip_interp: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FastPathDraws {
    pub solid: u32,
    pub rounded: u32,
    pub shadow: u32,
    pub clip_interp: u32,
    pub text_run: u32,
}

impl FastPathDraws {
    pub(crate) fn note_quad(&mut self, path: QuadPath) {
        match path {
            QuadPath::Solid => self.solid = self.solid.saturating_add(1),
            QuadPath::Rounded => self.rounded = self.rounded.saturating_add(1),
            QuadPath::Shadow => self.shadow = self.shadow.saturating_add(1),
            QuadPath::ClipInterp => self.clip_interp = self.clip_interp.saturating_add(1),
            QuadPath::QuadClip | QuadPath::Uber => {}
        }
    }

    pub(crate) fn note_text_run(&mut self, interp: bool) {
        if interp {
            self.text_run = self.text_run.saturating_add(1);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QuadPath {
    Solid,
    Rounded,
    Shadow,
    ClipInterp,
    QuadClip,
    Uber,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FastPathGates {
    pub solid: bool,
    pub rounded: bool,
    pub shadow: bool,
    pub clip_interp: bool,
    pub clip_single_item: bool,
    pub text_run: bool,
}

pub(crate) fn fast_path_gates() -> FastPathGates {
    #[cfg(feature = "perf-probe")]
    {
        FastPathGates {
            solid: crate::perf::gate::solid_fast_path(),
            rounded: crate::perf::gate::rounded_fast_path(),
            shadow: crate::perf::gate::shadow_fast_path(),
            clip_interp: crate::perf::gate::clip_interp_fast_path(),
            clip_single_item: crate::perf::gate::clip_single_item(),
            text_run: crate::perf::gate::text_run_interp(),
        }
    }
    #[cfg(not(feature = "perf-probe"))]
    {
        FastPathGates {
            solid: true,
            rounded: true,
            shadow: true,
            clip_interp: true,
            clip_single_item: true,
            text_run: true,
        }
    }
}

impl QuadPath {
    pub(crate) fn select(flags: Option<BatchDrawFlags>, gates: FastPathGates) -> Self {
        let flags = flags.unwrap_or_default();
        if gates.solid && flags.solid {
            Self::Solid
        } else if gates.rounded && flags.rounded {
            Self::Rounded
        } else if gates.shadow && flags.shadow {
            Self::Shadow
        } else if gates.clip_interp && flags.clip_interp {
            Self::ClipInterp
        } else if gates.clip_single_item && flags.single_clip {
            Self::QuadClip
        } else {
            Self::Uber
        }
    }
}

fn instance_is_solid(primitive: &GpuPrimitive) -> bool {
    primitive.params1[2] == KIND_QUAD
        && primitive.params1[0] == 0.0
        && primitive.params0[0] <= 0.0
        && primitive.params0[2] == GRADIENT_NONE
        && primitive.corner_radius == [0.0; 4]
}

fn instance_is_rounded(primitive: &GpuPrimitive) -> bool {
    primitive.params1[2] == KIND_QUAD
        && primitive.params1[0] == 0.0
        && primitive.params0[2] == GRADIENT_NONE
}

fn instance_is_shadow(primitive: &GpuPrimitive) -> bool {
    primitive.params1[2] == KIND_SHADOW && primitive.params1[0] == 0.0
}

fn instance_is_clip_interp(primitive: &GpuPrimitive) -> bool {
    primitive.params1[2] == KIND_QUAD
        && primitive.params1[0] != 0.0
        && primitive.params1[3] <= CLIP_SINGLE_ITEM_DEPTH as f32
        && primitive.params0[2] == GRADIENT_NONE
}

pub(crate) fn batch_draw_flags(bytes: &[u8], start: u32, len: u32) -> Option<BatchDrawFlags> {
    let mut flags = BatchDrawFlags {
        solid: true,
        rounded: true,
        shadow: true,
        single_clip: true,
        clip_interp: true,
    };
    for primitive in batch_entries(bytes, start, len)? {
        flags.solid &= instance_is_solid(&primitive);
        flags.rounded &= instance_is_rounded(&primitive);
        flags.shadow &= instance_is_shadow(&primitive);
        flags.single_clip &= primitive.params1[3] <= CLIP_SINGLE_ITEM_DEPTH as f32;
        flags.clip_interp &= instance_is_clip_interp(&primitive);
    }
    Some(flags)
}

pub(crate) fn run_is_interp(bytes: &[u8], run: u32) -> Option<bool> {
    let stride = GLYPH_RUN_BYTES;
    let begin = (run as usize).checked_mul(stride)?;
    let meta = bytes.get(begin..begin.checked_add(stride)?)?.get(32..40)?;
    let head = u32::from_ne_bytes(meta[0..4].try_into().ok()?);
    let clip_index = head & 0xFFFF;
    let clip_depth = (head >> 16) & 0xFF;
    Some(clip_index == 0 || clip_depth <= CLIP_SINGLE_ITEM_DEPTH)
}

pub(crate) fn batch_entries(
    bytes: &[u8],
    start: u32,
    len: u32,
) -> Option<impl Iterator<Item = GpuPrimitive> + '_> {
    if len == 0 {
        return None;
    }
    let stride = core::mem::size_of::<GpuPrimitive>();
    let begin = (start as usize).checked_mul(stride)?;
    let span = (len as usize).checked_mul(stride)?;
    let end = begin.checked_add(span)?;
    Some(
        bytes
            .get(begin..end)?
            .chunks_exact(stride)
            .map(bytemuck::pod_read_unaligned::<GpuPrimitive>),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        batch_draw_flags, instance_is_clip_interp, instance_is_rounded, instance_is_shadow,
        instance_is_solid, run_is_interp,
    };
    use crate::paint::instance::{
        GRADIENT_NONE, GpuGlyphRun, GpuPrimitive, KIND_IMAGE, KIND_QUAD, KIND_SHADOW,
    };

    fn run_bytes(clip_index: u32, clip_depth: u32) -> Vec<u8> {
        let run = GpuGlyphRun {
            color: [0.5, 0.25, 0.125, 1.0],
            clip_rect: [4.0, 6.0, 32.0, 24.0],
            meta: [clip_index | (clip_depth << 16), 3],
        };
        bytemuck::cast_slice(std::slice::from_ref(&run)).to_vec()
    }

    #[test]
    fn a_run_without_a_clip_or_with_a_single_item_takes_the_interp_run_pso() {
        assert_eq!(run_is_interp(&run_bytes(0, 0), 0), Some(true));
        assert_eq!(run_is_interp(&run_bytes(7, 1), 0), Some(true));
        assert_eq!(
            run_is_interp(&run_bytes(7, 2), 0),
            Some(false),
            "ClipBaked（链长 > 1）必须整 run 回退旧 quad_run"
        );
        assert_eq!(
            run_is_interp(&run_bytes(7, 9), 0),
            Some(false),
            "9 层链同样回退，不拆条"
        );
    }

    #[test]
    fn a_run_outside_the_cpu_mirror_image_never_takes_the_interp_run_pso() {
        let runs = run_bytes(0, 0);
        assert_eq!(run_is_interp(&[], 0), None);
        assert_eq!(run_is_interp(&runs, 1), None, "越界 run 不得被当作 interp");
        assert_eq!(
            run_is_interp(&runs[..39], 0),
            None,
            "不足一个 run 头的镜像必须回退"
        );
    }

    fn solid_primitive() -> GpuPrimitive {
        GpuPrimitive {
            bounds: [8.0, 8.0, 32.0, 24.0],
            corner_radius: [0.0; 4],
            color0: [1.0, 0.5, 0.25, 1.0],
            color1: [0.0; 4],
            params0: [0.0, 0.0, GRADIENT_NONE, 1.0],
            params1: [0.0, 0.0, KIND_QUAD, 0.0],
            uv: [0.0; 4],
            clip_rect: [0.0, 0.0, 1.0e30, 1.0e30],
        }
    }

    fn bytes(primitives: &[GpuPrimitive]) -> Vec<u8> {
        bytemuck::cast_slice(primitives).to_vec()
    }

    fn solid_flags(bytes: &[u8], start: u32, len: u32) -> bool {
        batch_draw_flags(bytes, start, len).is_some_and(|flags| flags.solid)
    }

    #[test]
    fn a_plain_unrounded_unclipped_quad_is_a_solid_instance() {
        assert!(instance_is_solid(&solid_primitive()));
        assert!(solid_flags(&bytes(&[solid_primitive()]), 0, 1));
    }

    #[test]
    fn rounded_bordered_gradient_clipped_and_shadow_instances_are_not_solid() {
        let mut rounded = solid_primitive();
        rounded.corner_radius = [4.0, 0.0, 0.0, 0.0];
        assert!(!instance_is_solid(&rounded));

        let mut bordered = solid_primitive();
        bordered.params0[0] = 2.0;
        assert!(!instance_is_solid(&bordered));

        let mut gradient = solid_primitive();
        gradient.params0[2] = 1.0;
        assert!(!instance_is_solid(&gradient));

        let mut clipped = solid_primitive();
        clipped.params1[0] = 3.0;
        assert!(!instance_is_solid(&clipped));

        let mut shadow = solid_primitive();
        shadow.params1[2] = KIND_SHADOW;
        assert!(!instance_is_solid(&shadow));
    }

    #[test]
    fn a_batch_is_solid_only_when_every_instance_in_the_range_is() {
        let mut rounded = solid_primitive();
        rounded.corner_radius = [4.0; 4];
        let entries = [solid_primitive(), rounded, solid_primitive()];
        let all = bytes(&entries);
        assert!(!solid_flags(&all, 0, 3), "混入一个圆角实例就必须整体回退");
        assert!(solid_flags(&all, 0, 1));
        assert!(!solid_flags(&all, 1, 1));
        assert!(solid_flags(&all, 2, 1));
    }

    #[test]
    fn a_batch_outside_the_cpu_mirror_image_is_never_solid() {
        let all = bytes(&[solid_primitive()]);
        assert!(!solid_flags(&[], 0, 1), "空镜像必须回退 uber-quad");
        assert!(!solid_flags(&all, 1, 1), "越界实例不得被当作 solid");
        assert!(!solid_flags(&all, 0, 2), "越界长度不得被当作 solid");
        assert!(!solid_flags(&all, 0, 0), "零长度批次不产生 solid draw");
    }

    #[test]
    fn one_batch_scan_reports_the_solid_and_single_clip_conditions() {
        let mut clipped = solid_primitive();
        clipped.params1[0] = 1.0;
        clipped.params1[3] = 1.0;
        let single = batch_draw_flags(&bytes(&[clipped]), 0, 1).expect("批次必须可读");
        assert!(!single.solid, "有 clip 索引的批次不得走 solid");
        assert!(single.single_clip, "链长 1 是单条预合成 clip 条件");

        let mut baked = solid_primitive();
        baked.params1[0] = 1.0;
        baked.params1[3] = 2.0;
        let baked = batch_draw_flags(&bytes(&[baked]), 0, 1).expect("批次必须可读");
        assert!(!baked.solid);
        assert!(!baked.single_clip, "链长 > 1 必须回退 uber-quad 的逐条链");

        let mut mixed = solid_primitive();
        mixed.params1[0] = 1.0;
        mixed.params1[3] = 2.0;
        let both = bytes(&[clipped, mixed]);
        let flags = batch_draw_flags(&both, 0, 2).expect("批次必须可读");
        assert!(!flags.solid);
        assert!(
            !flags.single_clip,
            "批次内任一链长 > 1 都不得整体切单条 PSO"
        );
    }

    #[test]
    fn a_clipped_quad_batch_enters_the_clip_interp_variant_only_for_plain_quads() {
        let mut clipped = rounded_primitive([6.0; 4]);
        clipped.params0[0] = 2.0;
        clipped.params1[0] = 1.0;
        clipped.params1[3] = 1.0;
        assert!(instance_is_clip_interp(&clipped));
        let flags = batch_draw_flags(&bytes(&[clipped]), 0, 1).expect("批次必须可读");
        assert!(
            flags.clip_interp,
            "圆角+边框+单条 clip 的 Quad 必须走 clip 插值器"
        );
        assert!(flags.single_clip);

        assert!(
            !instance_is_clip_interp(&rounded_primitive([6.0; 4])),
            "无 clip 的批次由 rounded/solid 接管"
        );

        let mut gradient = clipped;
        gradient.params0[2] = 1.0;
        assert!(
            !instance_is_clip_interp(&gradient),
            "渐变实例不得走 clip 插值器"
        );

        let mut baked = clipped;
        baked.params1[3] = 2.0;
        assert!(
            !instance_is_clip_interp(&baked),
            "ClipBaked 链必须回退 uber 的逐条链"
        );

        let mut image = clipped;
        image.params1[2] = KIND_IMAGE;
        assert!(
            !instance_is_clip_interp(&image),
            "非 KIND_QUAD 图元不得走 clip 插值器"
        );

        let mut shadow = clipped;
        shadow.params1[2] = KIND_SHADOW;
        assert!(!instance_is_clip_interp(&shadow));

        let mixed = batch_draw_flags(&bytes(&[clipped, gradient]), 0, 2).expect("批次必须可读");
        assert!(!mixed.clip_interp, "混入渐变实例必须整段回退（不拆条）");
        assert!(mixed.single_clip, "整段单条 clip 的回退仍是 quad_clip 通道");
    }

    fn rounded_primitive(radius: [f32; 4]) -> GpuPrimitive {
        let mut primitive = solid_primitive();
        primitive.corner_radius = radius;
        primitive
    }

    fn shadow_primitive() -> GpuPrimitive {
        let mut primitive = solid_primitive();
        primitive.params0 = [0.0, 12.0, GRADIENT_NONE, 7.0];
        primitive.params1 = [0.0, 0.0, KIND_SHADOW, 0.0];
        primitive
    }

    #[test]
    fn a_clip_free_gradient_free_quad_is_a_rounded_instance() {
        let rounded = rounded_primitive([6.0; 4]);
        assert!(instance_is_rounded(&rounded));
        assert!(!instance_is_solid(&rounded));
        assert!(!solid_flags(&bytes(&[rounded]), 0, 1));
        let flags = batch_draw_flags(&bytes(&[rounded]), 0, 1).expect("批次必须可读");
        assert!(flags.rounded);
        let bordered = {
            let mut primitive = rounded_primitive([6.0; 4]);
            primitive.params0[0] = 2.0;
            primitive
        };
        assert!(
            instance_is_rounded(&bordered),
            "边框由 nointerpolation 变体承载"
        );
        assert!(
            instance_is_rounded(&solid_primitive()),
            "方角实例也可走 rounded 变体"
        );
        let negative = {
            let mut primitive = rounded_primitive([6.0; 4]);
            primitive.bounds[2] = -12.0;
            primitive.bounds[3] = -4.0;
            primitive
        };
        assert!(
            instance_is_rounded(&negative),
            "负尺寸实例的分类只看 kind/clip/gradient"
        );
    }

    #[test]
    fn gradient_and_clipped_quads_do_not_enter_the_rounded_variant() {
        let mut gradient = rounded_primitive([6.0; 4]);
        gradient.params0[2] = 1.0;
        assert!(!instance_is_rounded(&gradient));
        let mut clipped = rounded_primitive([6.0; 4]);
        clipped.params1[0] = 1.0;
        assert!(!instance_is_rounded(&clipped));
        let mut shadow = shadow_primitive();
        shadow.corner_radius = [6.0; 4];
        assert!(!instance_is_rounded(&shadow));
        let glyph = {
            let mut primitive = rounded_primitive([6.0; 4]);
            primitive.params1[2] = 1.0;
            primitive
        };
        assert!(
            !instance_is_rounded(&glyph),
            "非 KIND_QUAD 不得走 rounded 变体"
        );
    }

    #[test]
    fn an_unclipped_shadow_instance_enters_the_shadow_variant() {
        let shadow = shadow_primitive();
        assert!(instance_is_shadow(&shadow));
        assert!(!instance_is_solid(&shadow));
        assert!(
            batch_draw_flags(&bytes(&[shadow]), 0, 1)
                .expect("批次")
                .shadow
        );
        let mut clipped = shadow_primitive();
        clipped.params1[0] = 1.0;
        clipped.params1[3] = 1.0;
        assert!(
            !instance_is_shadow(&clipped),
            "有 clip 链的阴影走 uber/clip 变体"
        );
        assert!(!instance_is_shadow(&solid_primitive()));
    }

    #[test]
    fn a_mixed_batch_only_takes_a_variant_when_every_instance_matches() {
        let rounded = rounded_primitive([6.0; 4]);
        let shadow = shadow_primitive();
        let mixed = bytes(&[rounded, shadow]);
        let flags = batch_draw_flags(&mixed, 0, 2).expect("批次必须可读");
        assert!(!flags.solid);
        assert!(!flags.rounded, "混入阴影实例不得整体切 rounded PSO");
        assert!(!flags.shadow, "混入圆角实例不得整体切 shadow PSO");
        assert!(flags.single_clip, "无 clip 的混合批次仍可走单条 clip 通道");
        let all_rounded = bytes(&[rounded, rounded_primitive([3.0; 4])]);
        let flags = batch_draw_flags(&all_rounded, 0, 2).expect("批次必须可读");
        assert!(flags.rounded, "整段圆角（含不同半径）必须走 rounded PSO");
        let solid_and_rounded = bytes(&[solid_primitive(), rounded]);
        let flags = batch_draw_flags(&solid_and_rounded, 0, 2).expect("批次必须可读");
        assert!(!flags.solid);
        assert!(flags.rounded, "方角与圆角混批由 rounded 变体整体接管");
    }
}

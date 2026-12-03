use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use smallvec::SmallVec;

use crate::{
    interaction::Easing,
    math::{DevicePixelRatio, LogicalRect, px},
    paint::{
        color::{Color, ColorResolver},
        geometry_store::GeometryStore,
        instance::InstanceEncoder,
        primitive::{Primitive, Quad, QuadPaint},
        scene::ChunkStore,
    },
    render::{
        backend::{compositor::GpuRenderer, readback::ReadbackImage},
        chain::{
            ChainId, ChainOwn, ChainStore, Channel, ClipId, EffectId, EffectNode, Palettes,
            TransformId,
        },
        layer::{LayerContent, LayerOp, LayerTarget, layer_slot},
        motion::{MotionBinding, MotionTable, MotionTrack, MotionValue},
        motion_gpu::MotionFrameData,
    },
    test_support::{
        pixels::{compare_pixels, pixel},
        snapshot::SnapshotImage,
    },
    window::WindowId,
};

const GROUP_ALPHA: f32 = 0.5;
const CURVE_END_ALPHA: f32 = 0.25;
const CURVE_HALF_SECONDS: u64 = 200;
const CURVE_MILLIS: u64 = 400;

pub(crate) struct LayerAlphaScene {
    pub scene: ChunkStore,
    pub layer: LayerOp,
    pub palette: Arc<Palettes>,
    pub table: Arc<MotionTable>,
    pub slot: u32,
    pub start: Instant,
    pub now: Instant,
}

impl LayerAlphaScene {
    pub(crate) fn authority(&self) -> (LayerOp, Arc<Palettes>) {
        let factor = self
            .table
            .evaluate(self.now)
            .layer_alpha
            .iter()
            .find_map(|(slot, factor)| (*slot == self.slot).then_some(*factor))
            .expect("layer alpha track must be in the CPU evaluation");
        let mut chains = ChainStore::new();
        let effect = chains.alloc_effect(EffectNode::new(
            EffectId::NONE,
            self.layer.composite * factor,
            0,
        ));
        chains.extend_chain(
            ChainId::NONE,
            ChainOwn {
                effect: Some(effect),
                ..ChainOwn::default()
            },
        );
        assert!(
            chains.set_effect_layer(effect, Channel::Layer, 0, self.layer.target),
            "the authoritative group must stay a Layer channel group"
        );
        assert!(
            chains.rebuild_palettes(DevicePixelRatio::ONE),
            "the authoritative alpha must rebuild the palette"
        );
        let mut layer = self.layer.clone();
        layer.effect = effect;
        layer.composite = chains.effect_alpha(effect).composite();
        (layer, chains.palette_payload())
    }
}

fn layer_quad(bounds: LogicalRect) -> Primitive {
    Primitive::Quad(Quad {
        bounds,
        corner_radius: [px(0.0); 4],
        paint: QuadPaint::Solid {
            fill: Color::WHITE,
            border: None,
        },
    })
}

pub(crate) fn layer_alpha_scene() -> LayerAlphaScene {
    let bounds = LogicalRect::new(px(0.0), px(0.0), px(64.0), px(64.0));
    let target = LayerTarget::bucket(bounds, DevicePixelRatio::ONE);
    let mut chains = ChainStore::new();
    let effect = chains.alloc_effect(EffectNode::new(EffectId::NONE, GROUP_ALPHA, 0));
    let base = chains.extend_chain(
        ChainId::NONE,
        ChainOwn {
            effect: Some(effect),
            ..ChainOwn::default()
        },
    );
    assert!(
        chains.set_effect_layer(effect, Channel::Layer, 0, target),
        "the scene group must be a Layer channel group"
    );
    assert!(
        chains.rebuild_palettes(DevicePixelRatio::ONE),
        "the layer palette must rebuild"
    );
    let palette = chains.palette_payload();
    let mut scene = ChunkStore::empty();
    let first = scene.new_chunk();
    assert!(scene.push(
        first,
        layer_quad(LogicalRect::new(px(0.0), px(0.0), px(48.0), px(48.0)))
    ));
    let second = scene.new_chunk();
    assert!(scene.push(
        second,
        layer_quad(LogicalRect::new(px(16.0), px(16.0), px(48.0), px(48.0)))
    ));
    scene.set_order(&[first, second]);
    for chunk in [first, second] {
        assert!(
            scene.set_chunk_effect(chunk, effect.index()),
            "layer content chunks must carry the group effect"
        );
    }
    let layer = LayerOp {
        effect,
        base,
        transform: TransformId::NONE,
        pivot: [0.0; 2],
        clip: ClipId::NONE,
        target,
        composite: chains.effect_alpha(effect).composite(),
        alpha_animated: false,
        transform_animated: false,
        depth: 0,
        nested: 0,
        parent: 0,
        bounds,
        origin: [0.0; 2],
        content_epoch: 0,
        structure_epoch: 0,
        cache: false,
        content: [first, second]
            .into_iter()
            .map(|chunk| LayerContent {
                chunk,
                translate: [0.0; 2],
                clips: SmallVec::new(),
            })
            .collect(),
    };
    let slot = layer_slot(&layer);
    let start = Instant::now();
    let now = start + Duration::from_millis(CURVE_HALF_SECONDS);
    let table = Arc::new(MotionTable::new(
        vec![MotionTrack {
            binding: MotionBinding::LayerAlpha {
                layer_slot: slot,
                alpha: Arc::from([effect.index()]),
                local: GROUP_ALPHA,
            },
            value: MotionValue::Scalar {
                from: GROUP_ALPHA,
                to: CURVE_END_ALPHA,
            },
            start,
            curve: crate::interaction::MotionCurve::Tween {
                duration: Duration::from_millis(CURVE_MILLIS),
                easing: Easing::Linear,
            },
        }],
        21,
    ));
    LayerAlphaScene {
        scene,
        layer,
        palette,
        table,
        slot,
        start,
        now,
    }
}

pub(crate) fn encode_layer_alpha_scene<'a>(
    scene: &LayerAlphaScene,
    encoder: &'a mut InstanceEncoder,
) -> &'a crate::paint::instance::InstanceBuffer {
    encoder
        .encode(
            &scene.scene,
            DevicePixelRatio::ONE,
            ColorResolver,
            &GeometryStore::new(),
        )
        .expect("encode layer alpha scene")
}

fn offscreen_renderer(size: (u32, u32)) -> Option<GpuRenderer> {
    #[cfg(windows)]
    {
        GpuRenderer::new_warp_offscreen(size).ok()
    }
    #[cfg(not(windows))]
    {
        Some(GpuRenderer::new_offscreen(size).expect("offscreen renderer"))
    }
}

fn gpu_lock() -> Option<std::sync::MutexGuard<'static, ()>> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        Some(crate::render::backend::device::gpu_test_lock())
    }
    #[cfg(target_os = "macos")]
    {
        None
    }
}

fn snapshot(image: ReadbackImage) -> SnapshotImage {
    SnapshotImage {
        width: image.width,
        height: image.height,
        rgba8: image.rgba8,
    }
}

fn motion_frame(scene: &LayerAlphaScene, generation: u64, seq: u64) -> Arc<MotionFrameData> {
    Arc::new(MotionFrameData {
        window: WindowId::from_raw(1),
        table: Arc::clone(&scene.table),
        generation,
        seq,
        now: scene.now,
        time_base: scene.start,
    })
}

#[test]
fn a_layer_group_alpha_animation_matches_the_cpu_authoritative_composite() {
    let _guard = gpu_lock();
    let Some(mut renderer) = offscreen_renderer((64, 64)) else {
        return;
    };
    let scene = layer_alpha_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_alpha_scene(&scene, &mut encoder);
    let mut animated = scene.layer.clone();
    animated.alpha_animated = true;
    let image = snapshot(
        renderer
            .render_motion_snapshot(
                buffer,
                Some(Arc::clone(&scene.palette)),
                Some(Arc::from(vec![animated])),
                motion_frame(&scene, 21, 5),
            )
            .expect("layer alpha motion snapshot"),
    );
    let report = renderer.take_motion_report().expect("motion report");
    assert_eq!(
        report.layer_value_for(scene.slot),
        Some(0.375),
        "半程曲线值必须是 CPU 权威 composite 的同一数值"
    );
    assert!(!report.done, "半程不得报告完成");
    assert_eq!(
        renderer.motion_counters(),
        (1, 1),
        "一帧一次 dispatch + 一次回读"
    );
    let (authority, authority_palette) = scene.authority();
    let reference = snapshot(
        renderer
            .render_snapshot(
                buffer,
                Some(authority_palette),
                Some(Arc::from(vec![authority])),
            )
            .expect("authority snapshot"),
    );
    assert_eq!(
        compare_pixels(&reference, &image, &[]).span,
        0,
        "层 α 表动画的 GPU 合成必须与 CPU 权威 LayerOp.composite 逐像素 0 diff"
    );
    let overlap = pixel(&image, 24, 24);
    let single = pixel(&image, 4, 4);
    assert_eq!(
        overlap, single,
        "层内重叠区与非重叠区必须是同一个组 α（组 α 只施加一次）：{overlap:?} vs {single:?}"
    );
    assert!(
        (160..=170).contains(&overlap[0]) && (90..=100).contains(&overlap[3]),
        "0.5 × 0.75 = 0.375 组 α 只合成一次（sRGB ≈164 / α ≈96），实际 {overlap:?}"
    );
    eprintln!(
        "layer alpha animation: report={:?} half={overlap:?} single={single:?} diff=0",
        report.layer_value_for(scene.slot)
    );
}

#[test]
fn an_over_budget_layer_pass_falls_back_to_the_baked_primitive_pixels() {
    let _guard = gpu_lock();
    let Some(mut renderer) = offscreen_renderer((64, 64)) else {
        return;
    };
    let scene = layer_alpha_scene();
    let mut encoder = InstanceEncoder::new();
    let buffer = encode_layer_alpha_scene(&scene, &mut encoder);
    let mut over_budget = scene.layer.clone();
    over_budget.alpha_animated = true;
    over_budget.target = LayerTarget::bucket(
        LogicalRect::new(px(0.0), px(0.0), px(8192.0), px(8192.0)),
        DevicePixelRatio::ONE,
    );
    assert_eq!(over_budget.target.physical_size(), [8192, 8192]);
    let image = snapshot(
        renderer
            .render_motion_snapshot(
                buffer,
                Some(Arc::clone(&scene.palette)),
                Some(Arc::from(vec![over_budget])),
                motion_frame(&scene, 22, 6),
            )
            .expect("over budget layer motion snapshot"),
    );
    let (_, authority_palette) = scene.authority();
    let reference = snapshot(
        renderer
            .render_snapshot(buffer, Some(authority_palette), Some(Arc::from(Vec::new())))
            .expect("baked primitive snapshot"),
    );
    assert_eq!(
        compare_pixels(&reference, &image, &[]).span,
        0,
        "层 pass 超预算回退必须与 CPU 权威 α 的逐图元烘焙路径逐像素 0 diff"
    );
    let single = pixel(&image, 4, 4);
    let overlap = pixel(&image, 24, 24);
    assert!(
        (94..=97).contains(&single[3]),
        "回退路径非重叠区 = 0.375 逐图元 α（α ≈96），实际 {single:?}"
    );
    assert!(
        overlap[3] > single[3] + 40,
        "回退路径重叠区必须是逐图元叠加的过冲（1-(1-0.375)² ≈155），实际 {overlap:?} vs {single:?}"
    );
    eprintln!("over budget fallback: single={single:?} overlap={overlap:?} diff=0");
}

use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use crate::{
    capacity::BackendMode,
    color::srgb_u8_to_linear,
    macos::{
        device::acquire_shared_context, pipeline::create_pso_bank_with_cache,
        renderer::MetalRenderer,
    },
    packet::{AtlasDirtyRectRef, AtlasPageRef, AtlasSource, EffectQuad, FramePacket, RenderBatch},
};

pub(crate) struct EmptyAtlas;

impl AtlasSource for EmptyAtlas {
    fn current_seq(&self) -> u64 {
        0
    }

    fn page_size(&self) -> u16 {
        64
    }

    fn page_count(&self) -> usize {
        0
    }

    fn page_ref(&self, _page: u16) -> Option<AtlasPageRef<'_>> {
        None
    }

    fn for_each_dirty_rect_since(
        &self,
        _after_seq: u64,
        _f: &mut dyn FnMut(AtlasDirtyRectRef<'_>),
    ) -> Option<()> {
        Some(())
    }
}

pub fn bench_metal_warm_binary_archive_init_us(iters: usize) -> f64 {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("metal ctx");
    let tmp_dir = std::env::temp_dir().join(format!("kytrix-metal-perf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).expect("create temp dir");
    let cache_path = tmp_dir.join("warm_perf.metallib");
    let cold = create_pso_bank_with_cache(&ctx.device, Some(cache_path.clone())).expect("cold");
    cold.wait_all_ready().expect("cold ready");
    let warm_once =
        create_pso_bank_with_cache(&ctx.device, Some(cache_path.clone())).expect("warm1");
    warm_once.wait_all_ready().expect("warm1 ready");

    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let bank = create_pso_bank_with_cache(&ctx.device, Some(cache_path.clone())).expect("warm");
        bank.wait_all_ready().expect("warm ready");
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

pub fn bench_metal_first_frame_with_readback_us(iters: usize) -> f64 {
    let bg = [
        srgb_u8_to_linear(0x18),
        srgb_u8_to_linear(0x18),
        srgb_u8_to_linear(0x1C),
        1.0,
    ];
    let fill = [
        srgb_u8_to_linear(0x25),
        srgb_u8_to_linear(0x63),
        srgb_u8_to_linear(0xEB),
        1.0,
    ];
    let quads = [EffectQuad {
        rect: [16.0, 16.0, 96.0, 64.0],
        radii: [6.0; 4],
        fills: [fill, [0.0; 4]],
        border_shadow: [[0.0; 4], [0.0; 4]],
        metrics: [0.0; 6],
        meta: [0, 0, 0, 0, 0, 0],
    }];
    let items = [RenderBatch::Quads { start: 0, count: 1 }];
    let packet = FramePacket {
        viewport_px: [256, 256],
        clear_color_linear: bg,
        generation: 1,
        quads: &quads,
        items: &items,
        ..FramePacket::empty()
    };
    let atlas = EmptyAtlas;

    let mut warm = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("warm");
    let _ = warm.render_first_frame(&packet, &atlas).expect("warm f");
    let _ = warm.readback().expect("warm rb");

    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let mut r = MetalRenderer::new_headless(256, 256, BackendMode::Auto).expect("r");
        let _ = r.render_first_frame(&packet, &atlas).expect("f1");
        let img = r.readback().expect("rb");
        black_box(img.width);
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

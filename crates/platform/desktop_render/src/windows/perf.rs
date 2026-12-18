use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use windows::Win32::Graphics::Direct3D12::ID3D12PipelineState;

use crate::{
    capacity::BackendMode,
    windows::{
        device::acquire_shared_context,
        pipeline::{PSO_COUNT, serialize_psos_to_library, try_load_psos_from_library},
    },
};

pub fn bench_pso_library_load_all_9_us(iters: usize) -> f64 {
    let ctx = acquire_shared_context(BackendMode::Auto).expect("d3d12 ctx");
    ctx.psos.wait_all_ready().expect("psos ready");
    let pso_refs: [&ID3D12PipelineState; PSO_COUNT] =
        std::array::from_fn(|i| ctx.psos.try_get(i).expect("pso"));
    let payload = serialize_psos_to_library(&ctx.device, &pso_refs)
        .expect("d3d12 device supports pipeline library");
    let _ = try_load_psos_from_library(&ctx.device, &ctx.root_sig, &payload);
    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let loaded =
            try_load_psos_from_library(&ctx.device, &ctx.root_sig, &payload).expect("load psos");
        black_box(loaded.len());
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}

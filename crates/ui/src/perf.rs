use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug)]
pub struct PerfMetric {
    pub name: &'static str,
    pub median_us: f64,
    pub ci_low_us: Option<f64>,
    pub ci_high_us: Option<f64>,
    pub max_us_redline: f64,
}

#[derive(Clone, Debug)]
pub struct PerfReport {
    pub os: &'static str,
    pub arch: &'static str,
    pub backend: &'static str,
    pub profile: String,
    pub metrics: Vec<PerfMetric>,
}

pub struct PerfSuite {
    report: PerfReport,
    rounds: usize,
}

impl PerfSuite {
    pub fn new(backend: &'static str) -> Self {
        if !cfg!(debug_assertions) {
            Self::spin_warmup_cpu();
        }
        let env_profile = std::env::var("KYTRIX_PERF_PROFILE").ok();
        let env_rounds = std::env::var("KYTRIX_PERF_ROUNDS").ok();
        Self::new_with(
            backend,
            Self::resolve_profile(env_profile.as_deref(), cfg!(debug_assertions)),
            Self::resolve_rounds(env_rounds.as_deref()),
        )
    }

    pub(crate) fn new_with(backend: &'static str, profile: String, rounds: usize) -> Self {
        Self {
            report: PerfReport {
                os: std::env::consts::OS,
                arch: std::env::consts::ARCH,
                backend,
                profile,
                metrics: Vec::new(),
            },
            rounds: rounds.max(1),
        }
    }

    pub(crate) fn resolve_profile(env_val: Option<&str>, debug: bool) -> String {
        match env_val {
            Some(v) if !v.trim().is_empty() => v.trim().to_owned(),
            _ if debug => String::from("dev"),
            _ => String::from("perf-gate"),
        }
    }

    pub(crate) fn resolve_rounds(env_val: Option<&str>) -> usize {
        env_val
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .max(1)
    }

    pub fn rounds(&self) -> usize {
        self.rounds
    }

    pub fn spin_warmup_cpu() {
        if !cfg!(debug_assertions) {
            Self::spin_warmup_cpu_for(Duration::from_millis(40));
        }
    }

    pub(crate) fn spin_warmup_cpu_for(duration: Duration) {
        let start = Instant::now();
        let mut acc = 0x9E37_79B9_7F4A_7C15u64;
        while start.elapsed() < duration {
            for _ in 0..1024 {
                acc = black_box(
                    acc.wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407),
                );
            }
        }
        black_box(acc);
    }

    pub(crate) fn measure_once_us(
        warmup: usize,
        iters: usize,
        debug: bool,
        f: &mut impl FnMut(),
    ) -> f64 {
        let (w, n) = if debug {
            (warmup.min(1), 3)
        } else {
            (warmup, iters.max(1))
        };
        for _ in 0..w {
            f();
        }
        let mut samples = Vec::with_capacity(n);
        for _ in 0..n {
            let t0 = Instant::now();
            f();
            samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    }

    pub(crate) fn measure_batched_once_us(
        warmup: usize,
        iters: usize,
        debug: bool,
        f: &mut impl FnMut(),
    ) -> f64 {
        if debug {
            f();
            let mut samples = Vec::with_capacity(3);
            for _ in 0..3 {
                let t0 = Instant::now();
                f();
                samples.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            }
            samples.sort_by(f64::total_cmp);
            return samples[samples.len() / 2];
        }
        for _ in 0..warmup {
            f();
        }
        let mut batch = 1usize;
        loop {
            let t0 = Instant::now();
            for _ in 0..batch {
                f();
            }
            let elapsed_us = t0.elapsed().as_secs_f64() * 1_000_000.0;
            if elapsed_us >= 250.0 || batch >= 16_384 {
                break;
            }
            batch = (batch * 2).min(16_384);
        }
        let n = iters.max(1);
        let mut samples = Vec::with_capacity(n);
        for _ in 0..n {
            let t0 = Instant::now();
            for _ in 0..batch {
                f();
            }
            samples.push((t0.elapsed().as_secs_f64() * 1_000_000.0) / (batch as f64));
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    }

    pub(crate) fn summarize_rounds(mut vals: Vec<f64>) -> (f64, Option<f64>, Option<f64>) {
        vals.sort_by(f64::total_cmp);
        let mid = vals.len() / 2;
        let median_us = if vals.len() % 2 == 1 {
            vals[mid]
        } else {
            (vals[mid - 1] + vals[mid]) * 0.5
        };
        if vals.len() >= 4 {
            (median_us, Some(vals[1]), Some(vals[vals.len() - 2]))
        } else {
            (median_us, vals.first().copied(), vals.last().copied())
        }
    }

    fn record_sampled(
        &mut self,
        name: &'static str,
        max_us_redline: f64,
        mut sample_once: impl FnMut() -> f64,
    ) {
        if self.rounds <= 1 {
            let median_us = sample_once();
            self.record_metric(name, median_us, None, None, max_us_redline);
            return;
        }
        let _ = sample_once();
        let mut vals = Vec::with_capacity(self.rounds);
        for round_idx in 0..self.rounds {
            if round_idx > 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            vals.push(sample_once());
        }
        let (median_us, ci_low_us, ci_high_us) = Self::summarize_rounds(vals);
        self.record_metric(name, median_us, ci_low_us, ci_high_us, max_us_redline);
    }

    pub fn measure_us(
        &mut self,
        name: &'static str,
        warmup: usize,
        iters: usize,
        max_us_redline: f64,
        mut f: impl FnMut(),
    ) {
        self.record_sampled(name, max_us_redline, || {
            Self::measure_once_us(warmup, iters, cfg!(debug_assertions), &mut f)
        });
    }

    pub fn measure_batched_us(
        &mut self,
        name: &'static str,
        warmup: usize,
        iters: usize,
        max_us_redline: f64,
        mut f: impl FnMut(),
    ) {
        self.record_sampled(name, max_us_redline, || {
            Self::measure_batched_once_us(warmup, iters, cfg!(debug_assertions), &mut f)
        });
    }

    pub fn measure_probe_us(
        &mut self,
        name: &'static str,
        max_us_redline: f64,
        mut f: impl FnMut() -> f64,
    ) {
        self.record_sampled(name, max_us_redline, &mut f);
    }

    pub fn record_metric(
        &mut self,
        name: &'static str,
        median_us: f64,
        ci_low_us: Option<f64>,
        ci_high_us: Option<f64>,
        max_us_redline: f64,
    ) {
        self.report.metrics.push(PerfMetric {
            name,
            median_us,
            ci_low_us,
            ci_high_us,
            max_us_redline,
        });
    }

    pub fn report(&self) -> &PerfReport {
        &self.report
    }

    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("{\"os\":\"");
        push_json_escaped(&mut out, self.report.os);
        out.push_str("\",\"arch\":\"");
        push_json_escaped(&mut out, self.report.arch);
        out.push_str("\",\"backend\":\"");
        push_json_escaped(&mut out, self.report.backend);
        out.push_str("\",\"profile\":\"");
        push_json_escaped(&mut out, &self.report.profile);
        out.push_str("\",\"metrics\":[");
        for (i, m) in self.report.metrics.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"name\":\"");
            push_json_escaped(&mut out, m.name);
            let _ = write!(out, "\",\"median_us\":{:.3}", m.median_us);
            if let (Some(lo), Some(hi)) = (m.ci_low_us, m.ci_high_us) {
                let _ = write!(out, ",\"ci_low_us\":{lo:.3},\"ci_high_us\":{hi:.3}");
            }
            let _ = write!(out, ",\"max_us_redline\":{:.3}}}", m.max_us_redline);
        }
        out.push_str("]}");
        out
    }

    pub fn finish(self) {
        self.finish_with(
            std::env::var_os("KYTRIX_PERF_GATE_XTASK").is_some(),
            !cfg!(debug_assertions),
        );
    }

    pub(crate) fn finish_with(self, xtask_mode: bool, enforce_redlines: bool) {
        for m in &self.report.metrics {
            let passed = m.median_us.is_finite() && m.median_us <= m.max_us_redline;
            let tag = if passed { "PASS" } else { "FAIL" };
            println!(
                "[{tag}] {} median={:.3}us redline={:.3}us",
                m.name, m.median_us, m.max_us_redline
            );
        }
        if xtask_mode {
            println!("\nPERF_GATE_JSON:{}", self.to_json());
            return;
        }
        if enforce_redlines {
            for m in &self.report.metrics {
                assert!(
                    m.median_us.is_finite() && m.median_us <= m.max_us_redline,
                    "perf redline `{}` failed: median={:.2}us > {:.2}us",
                    m.name,
                    m.median_us,
                    m.max_us_redline
                );
            }
        }
    }
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
}

#[cfg(target_os = "windows")]
pub fn bench_pso_library_load_all_9_us(iters: usize) -> f64 {
    platform_desktop_render::windows::perf::bench_pso_library_load_all_9_us(iters)
}

#[cfg(target_os = "windows")]
pub fn bench_modal_wm_size_nonblocking_us(iters: usize) -> f64 {
    platform_desktop_window::windows::perf::bench_modal_wm_size_nonblocking_us(iters)
}

#[cfg(target_os = "macos")]
pub fn bench_metal_warm_binary_archive_init_us(iters: usize) -> f64 {
    platform_desktop_render::macos::perf::bench_metal_warm_binary_archive_init_us(iters)
}

#[cfg(target_os = "macos")]
pub fn bench_metal_first_frame_with_readback_us(iters: usize) -> f64 {
    platform_desktop_render::macos::perf::bench_metal_first_frame_with_readback_us(iters)
}

#[cfg(target_os = "macos")]
pub fn bench_mac_fonts_targeted_load_us(iters: usize) -> f64 {
    use platform_font::{api::SystemFontLocator, macos::MacOsFontLocator};

    let families = [
        ".AppleSystemUIFont",
        "SF Pro Text",
        "Helvetica Neue",
        "PingFang SC",
        "Menlo",
        "Apple Color Emoji",
    ];
    let spec = MacOsFontLocator.core_spec();
    let warm_paths = MacOsFontLocator.resolve_font_paths(&families);
    let _ = crate::text::fonts::build_targeted_font_context_from_paths(
        &warm_paths,
        spec.generic_bindings,
    );

    let n = iters.max(1);
    let mut samples: Vec<Duration> = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let paths = MacOsFontLocator.resolve_font_paths(&families);
        let ctx = crate::text::fonts::build_targeted_font_context_from_paths(
            &paths,
            spec.generic_bindings,
        );
        black_box(ctx.is_some());
        samples.push(t0.elapsed());
    }
    samples.sort();
    samples[samples.len() / 2].as_secs_f64() * 1_000_000.0
}
